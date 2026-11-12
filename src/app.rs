//! The viewer: event handling, commands, and drawing, on one event loop.

use std::io::Read;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use calloop::signals::{Signal, Signals};
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, LoopHandle, LoopSignal, RegistrationToken};

use crate::command::{Axis, Close, Command, Parser, Rotate, Setting, Zoom};
use crate::config::Options;
use crate::console::{Console, KeyOutcome};
use crate::expand::{self, EXPAND_ERROR_TEXT, Snapshot, Template};
use crate::image::{Image, ImageError, Loaded, Loader, RequestId, Source};
use crate::ipc;
use crate::keys::{self, Binds, KeyMatch, KeySequence};
use crate::playlist::{Arrival, Entry, Playlist, Recursion, StartOutcome};
use crate::render::{self, Canvas, Texture};
use crate::repeat::{KeyRepeat, RepeatRate};
use crate::text::{self, Font, FontSpec, Overlay, OverlayPosition};
use crate::viewport::{Flip, Size, Viewport, ZoomAnchor};
use crate::window::{KeyPress, RepeatInfo, Window, WindowApp, WindowEvent, WindowOptions};

/// Everything the viewer needs at startup, already merged from the config
/// file and the command line.
pub struct Startup {
    pub options: Options,
    pub aliases: Vec<(String, String)>,
    pub binds: Binds,
    pub playlist: Playlist,
    /// `-n`: the path or index to show first.
    pub start: Option<String>,
    /// `-c`: commands to run once the window is open.
    pub commands: Vec<String>,
    /// Image data read from stdin for the `-` entry.
    pub stdin_data: Option<Arc<[u8]>>,
    /// Read playlist paths from stdin, one per line.
    pub paths_from_stdin: bool,
    pub app_id: String,
}

/// Opens the window and runs until the user quits. Returns the playlist
/// entries still open, for `-l`.
pub fn run(startup: Startup) -> anyhow::Result<Vec<String>> {
    let mut event_loop: EventLoop<'static, App> = EventLoop::try_new()?;
    let handle = event_loop.handle();
    // Registered before any thread starts, so every later thread inherits
    // the blocked mask and only the event loop receives these signals.
    let stop = event_loop.get_signal();
    handle
        .insert_source(
            Signals::new(&[Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP])?,
            move |_, _, _| stop.stop(),
        )
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let window = Window::open(
        &WindowOptions {
            app_id: startup.app_id.clone(),
            title: "imvr".to_owned(),
            width: u32::try_from(startup.options.width).unwrap_or(1),
            height: u32::try_from(startup.options.height).unwrap_or(1),
            fullscreen: startup.options.fullscreen,
        },
        &handle,
    )?;

    let (loader, loaded) = Loader::spawn()?;
    handle
        .insert_source(loaded, |event, _, app: &mut App| {
            if let calloop::channel::Event::Msg(loaded) = event {
                app.on_loaded(loaded);
            }
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;

    let ipc = match ipc::Server::bind(&ipc::socket_path(std::process::id())) {
        Ok((server, commands)) => {
            handle
                .insert_source(commands, |event, _, app: &mut App| {
                    if let calloop::channel::Event::Msg(command) = event {
                        app.run_command(&command);
                        app.refresh();
                    }
                })
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            Some(server)
        }
        Err(err) => {
            log(&err.to_string());
            None
        }
    };

    if startup.paths_from_stdin {
        let paths = crate::playlist::spawn_path_reader(std::io::stdin());
        handle
            .insert_source(paths, |event, _, app: &mut App| app.on_stdin_path(event))
            .map_err(|e| anyhow::anyhow!("{e}"))?;
    }

    handle
        .insert_source(
            Timer::from_duration(MODIFIED_POLL),
            |_, _, app: &mut App| {
                if app.playlist.poll_modified() {
                    app.load_current(LoadKind::Reload);
                }
                TimeoutAction::ToDuration(MODIFIED_POLL)
            },
        )
        .map_err(|e| anyhow::anyhow!("{e}"))?;

    let mut app = App::new(
        startup,
        window,
        handle,
        event_loop.get_signal(),
        loader,
        ipc,
    );
    app.start();
    event_loop.run(None, &mut app, |_| {})?;
    Ok(app
        .playlist
        .entries()
        .iter()
        .map(ToString::to_string)
        .collect())
}

const MODIFIED_POLL: Duration = Duration::from_secs(1);

fn log(message: &str) {
    eprintln!("imvr: {message}");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoadKind {
    /// A newly selected image: fit it to the window.
    New,
    /// The shown file changed on disk: keep the view.
    Reload,
}

struct Shown {
    image: Image,
    frame: usize,
    texture: Texture,
}

impl Shown {
    fn new(image: Image) -> Option<Self> {
        let texture = Texture::new(&image.frames().first()?.bitmap);
        Some(Self {
            image,
            frame: 0,
            texture,
        })
    }

    fn size(&self) -> Size {
        self.texture.size()
    }

    fn is_animated(&self) -> bool {
        self.image.frames().len() > 1
    }

    fn delay(&self) -> Duration {
        self.image
            .frames()
            .get(self.frame)
            .map_or(Duration::ZERO, |f| f.delay)
    }

    fn advance(&mut self) {
        let frames = self.image.frames();
        if frames.len() < 2 {
            return;
        }
        self.frame = (self.frame + 1) % frames.len();
        self.texture = Texture::new(&frames[self.frame].bitmap);
    }
}

/// Seconds shown per image, and how long the current image has been shown
/// while playing.
struct Slideshow {
    duration: f64,
    elapsed: Duration,
    running_since: Option<Instant>,
}

impl Slideshow {
    fn elapsed(&self, now: Instant) -> Duration {
        self.elapsed + self.running_since.map_or(Duration::ZERO, |t| now - t)
    }
}

/// The viewer's state. It is the event loop's data, so every handler gets
/// `&mut App` on the loop's one thread.
pub struct App {
    window: Window,
    handle: LoopHandle<'static, App>,
    signal: LoopSignal,
    options: Options,
    parser: Parser,
    binds: Binds,
    console: Console,
    repeat: KeyRepeat<u32>,
    repeat_press: Option<KeyPress>,
    repeat_timer: Option<RegistrationToken>,
    playlist: Playlist,
    loader: Loader,
    pending: Option<(RequestId, LoadKind)>,
    stdin_data: Option<Arc<[u8]>>,
    paths_from_stdin: bool,
    start: Option<String>,
    commands: Vec<String>,
    shown: Option<Shown>,
    viewport: Viewport,
    playing: bool,
    frame_timer: Option<RegistrationToken>,
    slideshow: Slideshow,
    slideshow_timer: Option<RegistrationToken>,
    title: Option<Template>,
    overlay_text: Option<Template>,
    font: Option<Font>,
    ui_scale: u32,
    _ipc: Option<ipc::Server>,
}

impl WindowApp for App {
    fn window(&mut self) -> &mut Window {
        &mut self.window
    }

    fn on_window_event(&mut self, event: WindowEvent) {
        match event {
            WindowEvent::Redraw => {
                self.draw();
                return;
            }
            WindowEvent::Resized {
                width,
                height,
                scale,
            } => {
                let image = self.shown.as_ref().map(Shown::size);
                self.viewport
                    .resize(Size::new(width, height), image, self.options.scaling_mode);
                self.ui_scale = scale.factor().round().max(1.0) as u32;
            }
            WindowEvent::CloseRequested => self.signal.stop(),
            WindowEvent::KeyPressed(press) => {
                self.repeat
                    .press(press.keycode, press.repeats, Instant::now());
                if press.repeats {
                    self.repeat_press = Some(press.clone());
                }
                self.arm_repeat();
                self.on_key(&press);
            }
            WindowEvent::KeyRepeated(press) => self.on_key(&press),
            WindowEvent::KeyReleased { keycode } => {
                self.repeat.release(keycode);
                self.arm_repeat();
            }
            WindowEvent::KeyboardLeft => {
                self.repeat.leave();
                self.arm_repeat();
            }
            WindowEvent::KeyboardEntered => {}
            WindowEvent::RepeatInfo(info) => {
                self.repeat.set_rate(match info {
                    RepeatInfo::Disabled => RepeatRate::Disabled,
                    RepeatInfo::Enabled { rate, delay } => RepeatRate::Enabled {
                        delay,
                        interval: Duration::from_secs(1) / rate.get(),
                    },
                });
                self.arm_repeat();
            }
            WindowEvent::Dragged { dx, dy } => {
                if let Some(image) = self.image_size() {
                    self.viewport.pan(dx, dy, image);
                }
            }
            WindowEvent::Scrolled { x, y, dy, .. } => {
                if let Some(image) = self.image_size() {
                    self.viewport
                        .zoom(image, ZoomAnchor::Point { x, y }, -dy as i32);
                }
            }
        }
        self.refresh();
    }
}

impl App {
    fn new(
        startup: Startup,
        window: Window,
        handle: LoopHandle<'static, App>,
        signal: LoopSignal,
        loader: Loader,
        ipc: Option<ipc::Server>,
    ) -> Self {
        let options = startup.options;
        let mut parser = Parser::new();
        for (name, target) in &startup.aliases {
            parser.add_alias(name, target);
        }
        let (width, height) = window.size();
        let mut viewport = Viewport::new(Size::new(width, height));
        viewport.set_pan_factor(options.initial_pan.x, options.initial_pan.y);
        let title = template(&options.title_text, expand::DEFAULT_TITLE_TEXT);
        let overlay_text = template(&options.overlay_text, expand::DEFAULT_OVERLAY_TEXT);
        let font = Font::load(&FontSpec {
            family: options.overlay_font.name.clone(),
            size: u32::try_from(options.overlay_font.size).unwrap_or(0),
        })
        .map_err(|e| log(&e.to_string()))
        .ok();
        Self {
            window,
            handle,
            signal,
            slideshow: Slideshow {
                duration: options.slideshow_duration,
                elapsed: Duration::ZERO,
                running_since: Some(Instant::now()),
            },
            options,
            parser,
            binds: startup.binds,
            console: Console::default(),
            repeat: KeyRepeat::new(RepeatRate::Disabled),
            repeat_press: None,
            repeat_timer: None,
            playlist: startup.playlist,
            loader,
            pending: None,
            stdin_data: startup.stdin_data,
            paths_from_stdin: startup.paths_from_stdin,
            start: startup.start,
            commands: startup.commands,
            shown: None,
            viewport,
            playing: true,
            frame_timer: None,
            slideshow_timer: None,
            title,
            overlay_text,
            font,
            ui_scale: 1,
            _ipc: ipc,
        }
    }

    fn start(&mut self) {
        if let Some(spec) = self.start.clone() {
            let arrival = if self.paths_from_stdin {
                Arrival::Streaming
            } else {
                Arrival::Complete
            };
            match self.playlist.select_start(&spec, arrival) {
                StartOutcome::Selected => self.start = None,
                StartOutcome::Pending => {}
                StartOutcome::Invalid => {
                    log(&format!("Invalid starting image: {spec}"));
                    self.start = None;
                }
            }
        }
        for command in std::mem::take(&mut self.commands) {
            self.run_command(&command);
        }
        self.schedule_slideshow();
        self.refresh();
    }

    /// Applies the effects of any state change: quits once a non-looping
    /// playlist wraps, loads a newly selected image, updates the title, and
    /// asks for a redraw.
    fn refresh(&mut self) {
        if !self.options.loop_input && self.playlist.wrapped() {
            self.signal.stop();
            return;
        }
        while self.playlist.take_changed() {
            self.load_current(LoadKind::New);
        }
        let title = self.expand(self.title.as_ref());
        self.window.set_title(&title);
        self.window.request_redraw();
    }

    fn load_current(&mut self, kind: LoadKind) {
        let source = match self.playlist.current() {
            None => {
                self.pending = None;
                self.shown = None;
                self.schedule_frame();
                return;
            }
            Some(Entry::File(path)) => Source::File(path.clone()),
            Some(Entry::Stdin) => match &self.stdin_data {
                Some(data) => Source::Memory(Arc::clone(data)),
                None => {
                    self.playlist.remove(self.playlist.index());
                    return;
                }
            },
        };
        let kind = match self.pending {
            Some((_, LoadKind::New)) => LoadKind::New,
            _ => kind,
        };
        self.pending = Some((self.loader.request(source), kind));
    }

    fn on_loaded(&mut self, loaded: Loaded) {
        let Some((id, kind)) = self.pending else {
            return;
        };
        if loaded.id != id {
            return;
        }
        self.pending = None;
        match loaded.result {
            Ok(image) => {
                let Some(shown) = Shown::new(image) else {
                    return;
                };
                let size = shown.size();
                self.shown = Some(shown);
                if kind == LoadKind::New {
                    self.viewport.rescale(size, self.options.scaling_mode);
                    self.playing = true;
                    self.schedule_slideshow();
                }
                self.schedule_frame();
            }
            Err(ImageError::Superseded) => {}
            Err(err) => {
                let entry = self
                    .playlist
                    .current()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                if entry == "-" {
                    self.stdin_data = None;
                    log("Failed to load image from stdin.");
                } else {
                    log(&format!("Failed to open {entry}: {err}"));
                }
                self.playlist.remove(self.playlist.index());
            }
        }
        self.refresh();
    }

    fn on_stdin_path(&mut self, event: calloop::channel::Event<std::path::PathBuf>) {
        let arrival = match event {
            calloop::channel::Event::Msg(path) => {
                self.playlist.add(path, self.recursion(false));
                Arrival::Streaming
            }
            calloop::channel::Event::Closed => Arrival::Complete,
        };
        if let Some(spec) = self.start.clone() {
            match self.playlist.select_start(&spec, arrival) {
                StartOutcome::Selected => self.start = None,
                StartOutcome::Pending => {}
                StartOutcome::Invalid => {
                    if arrival == Arrival::Complete {
                        log(&format!("Invalid starting image: {spec}"));
                        self.start = None;
                    }
                }
            }
        }
        self.refresh();
    }

    fn on_key(&mut self, press: &KeyPress) {
        let description = keys::describe_key(press.modifiers, &press.keysym);
        if self.console.prompt().is_some() {
            match self.console.key(description.as_deref().unwrap_or("")) {
                KeyOutcome::Submit(line) => self.run_command(&line),
                KeyOutcome::Handled => {}
                KeyOutcome::Ignored => self.console.input(&press.text),
            }
            return;
        }
        if press.keysym == "colon" {
            self.console.activate();
            return;
        }
        let Some(description) = description else {
            return;
        };
        if let KeyMatch::Commands(commands) = self.binds.handle_key(&description) {
            let commands = commands.to_vec();
            for command in commands {
                self.run_command(&command);
            }
        }
    }

    /// Keeps exactly one repeat timer, due when [`KeyRepeat`] says the next
    /// repeat is, or none when no key repeats.
    fn arm_repeat(&mut self) {
        if let Some(token) = self.repeat_timer.take() {
            self.handle.remove(token);
        }
        let Some(due) = self.repeat.deadline() else {
            return;
        };
        self.repeat_timer = self.arm(due, |app| {
            app.repeat_timer = None;
            if app.repeat.poll(Instant::now()).is_some()
                && let Some(press) = app.repeat_press.clone()
            {
                app.on_key(&press);
                app.refresh();
            }
            app.arm_repeat();
        });
    }

    fn arm(&self, due: Instant, fire: fn(&mut App)) -> Option<RegistrationToken> {
        self.handle
            .insert_source(Timer::from_deadline(due), move |_, _, app: &mut App| {
                fire(app);
                TimeoutAction::Drop
            })
            .map_err(|e| log(&e.to_string()))
            .ok()
    }

    fn schedule_frame(&mut self) {
        if let Some(token) = self.frame_timer.take() {
            self.handle.remove(token);
        }
        let Some(shown) = &self.shown else { return };
        if !self.playing || !shown.is_animated() || shown.delay().is_zero() {
            return;
        }
        self.frame_timer = self.arm(Instant::now() + shown.delay(), |app| {
            app.frame_timer = None;
            if let Some(shown) = &mut app.shown {
                shown.advance();
            }
            app.schedule_frame();
            app.window.request_redraw();
        });
    }

    fn restart_slideshow(&mut self) {
        self.slideshow.elapsed = Duration::ZERO;
        self.slideshow.running_since = self.playing.then(Instant::now);
        self.schedule_slideshow();
    }

    fn schedule_slideshow(&mut self) {
        if let Some(token) = self.slideshow_timer.take() {
            self.handle.remove(token);
        }
        let now = Instant::now();
        if self.playing {
            self.slideshow.running_since.get_or_insert(now);
        } else if let Some(since) = self.slideshow.running_since.take() {
            self.slideshow.elapsed += now - since;
        }
        if !self.playing || self.slideshow.duration <= 0.0 {
            return;
        }
        let duration = Duration::from_secs_f64(self.slideshow.duration);
        let left = duration.saturating_sub(self.slideshow.elapsed(now));
        self.slideshow_timer = self.arm(now + left, |app| {
            app.slideshow_timer = None;
            app.playlist.step(1);
            app.viewport.reset_transform();
            app.restart_slideshow();
            app.refresh();
        });
    }

    fn image_size(&self) -> Option<Size> {
        self.shown.as_ref().map(Shown::size)
    }

    fn recursion(&self, recursive: bool) -> Recursion {
        if recursive || self.options.recursive {
            Recursion::Recursive
        } else {
            Recursion::Flat
        }
    }

    /// Runs one command, logging it if it does not parse.
    fn run_command(&mut self, text: &str) {
        match self.parser.parse(text) {
            Ok(command) => self.execute(command),
            Err(err) => log(&format!("{err}: {}", text.trim())),
        }
    }

    fn execute(&mut self, command: Command) {
        let image = self.image_size();
        match command {
            Command::Quit => self.signal.stop(),
            Command::Pan { x, y } => {
                if let Some(image) = image {
                    self.viewport.pan(x, y, image);
                }
            }
            Command::Next(n) => self.navigate(|p| p.step(n)),
            Command::Prev(n) => self.navigate(|p| p.step(-n)),
            Command::Goto(i) => self.navigate(|p| p.goto(if i >= 0 { i + 1 } else { i })),
            Command::Zoom(zoom) => {
                if let Some(image) = image {
                    match zoom {
                        Zoom::Actual => self.viewport.scale_to_actual(image),
                        Zoom::By(factor) => {
                            self.viewport
                                .scale_by(image, ZoomAnchor::ImageCenter, factor);
                        }
                    }
                }
            }
            Command::Rotate(Rotate::By(degrees)) => self.viewport.rotate_by(degrees),
            Command::Rotate(Rotate::To(degrees)) => self.viewport.rotate_to(degrees),
            Command::Flip(Axis::Horizontal) => self.viewport.flip(Flip::Horizontal),
            Command::Flip(Axis::Vertical) => self.viewport.flip(Flip::Vertical),
            Command::Open { recursive, paths } => {
                let words = expand::expand_words(&paths, &self.snapshot(&self.current_file()));
                match words {
                    Ok(words) => {
                        let recursion = self.recursion(recursive);
                        for word in words {
                            self.playlist.add(word, recursion);
                        }
                    }
                    Err(err) => log(&err.to_string()),
                }
            }
            Command::Close(close) => {
                match close {
                    Close::Current => self.playlist.remove(self.playlist.index()),
                    Close::Index(i) => self.playlist.remove(i),
                    Close::All => self.playlist.clear(),
                }
                self.restart_slideshow();
            }
            Command::Fullscreen => {
                let fullscreen = !self.window.is_fullscreen();
                self.window.set_fullscreen(fullscreen);
            }
            Command::Overlay => self.options.overlay = !self.options.overlay,
            Command::Exec(shell) => self.exec(&shell),
            Command::Center => {
                if let Some(image) = image {
                    self.viewport.center(image);
                }
            }
            Command::Reset => {
                self.viewport.reset_transform();
                if let Some(image) = image {
                    self.viewport.rescale(image, self.options.scaling_mode);
                }
            }
            Command::NextFrame => {
                if let Some(shown) = &mut self.shown {
                    shown.advance();
                }
                self.schedule_frame();
            }
            Command::TogglePlaying => {
                self.playing = !self.playing;
                self.schedule_frame();
                self.schedule_slideshow();
            }
            Command::Scaling(setting) => {
                self.options.scaling_mode = match setting {
                    Setting::Next => self.options.scaling_mode.next(),
                    Setting::To(mode) => mode,
                };
                if let Some(image) = image {
                    self.viewport.rescale(image, self.options.scaling_mode);
                }
            }
            Command::Upscaling(setting) => {
                self.options.upscaling_method = match setting {
                    Setting::Next => self.options.upscaling_method.next(),
                    Setting::To(method) => method,
                };
            }
            Command::Slideshow(change) => {
                self.slideshow.duration = change.apply(self.slideshow.duration);
                self.schedule_slideshow();
            }
            Command::Background(background) => self.options.background = background,
            Command::Bind { keys, commands } => match keys.parse::<KeySequence>() {
                Ok(keys) => {
                    if self.binds.bind(&keys, &commands).is_err() {
                        log(&format!("Bind conflict for {}", keys.keys().concat()));
                    }
                }
                Err(err) => log(&err.to_string()),
            },
        }
    }

    fn navigate(&mut self, select: impl FnOnce(&mut Playlist)) {
        select(&mut self.playlist);
        self.viewport.reset_transform();
        self.restart_slideshow();
    }

    /// Runs a shell command with the `imvr_*` variables, without blocking
    /// the viewer.
    fn exec(&self, shell: &str) {
        let file = self.current_file();
        let vars = self.snapshot(&file).vars();
        let spawned = std::process::Command::new("sh")
            .arg("-c")
            .arg(shell)
            .envs(vars)
            .stdin(Stdio::null())
            .spawn();
        match spawned {
            Ok(mut child) => {
                std::thread::spawn(move || child.wait());
            }
            Err(err) => log(&format!("exec failed: {err}")),
        }
    }

    fn current_file(&self) -> String {
        self.playlist
            .current()
            .map(ToString::to_string)
            .unwrap_or_default()
    }

    fn snapshot<'a>(&self, current_file: &'a str) -> Snapshot<'a> {
        let size = self.image_size();
        Snapshot {
            pid: std::process::id(),
            current_file,
            scaling_mode: self.options.scaling_mode,
            loading: self.pending.is_some(),
            current_index: self.playlist.index(),
            file_count: self.playlist.entries().len(),
            width: size.map_or(0, |s| s.width),
            height: size.map_or(0, |s| s.height),
            scale: self.viewport.scale(),
            slideshow_duration: self.slideshow.duration,
            slideshow_elapsed: self.slideshow.elapsed(Instant::now()).as_secs_f64(),
        }
    }

    fn expand(&self, template: Option<&Template>) -> String {
        let file = self.current_file();
        template
            .and_then(|t| t.expand(&self.snapshot(&file)).ok())
            .unwrap_or_else(|| EXPAND_ERROR_TEXT.to_owned())
    }

    fn draw(&mut self) {
        let overlay_text = self
            .options
            .overlay
            .then(|| self.expand(self.overlay_text.as_ref()));
        let Self {
            window,
            viewport,
            shown,
            options,
            font,
            console,
            ui_scale,
            ..
        } = self;
        let result = window.present(|frame| {
            let canvas = Canvas::new(frame.pixels, frame.width, frame.height, frame.stride);
            let mut canvas = match canvas {
                Ok(canvas) => canvas,
                Err(err) => return log(&err.to_string()),
            };
            match shown.as_ref().and_then(|s| s.image.vector()) {
                Some(tree) => render::draw_vector(&mut canvas, viewport, tree, options.background),
                None => render::draw(
                    &mut canvas,
                    viewport,
                    shown.as_ref().map(|s| &s.texture),
                    options.background,
                    options.upscaling_method,
                ),
            }
            let Some(font) = font else { return };
            if let Some(text) = &overlay_text {
                let overlay = Overlay {
                    text,
                    position: if options.overlay_position_bottom {
                        OverlayPosition::Bottom
                    } else {
                        OverlayPosition::Top
                    },
                    text_color: options.overlay_text_color,
                    text_alpha: options.overlay_text_alpha,
                    background_color: options.overlay_background_color,
                    background_alpha: options.overlay_background_alpha,
                };
                text::draw_overlay(&mut canvas, font, &overlay, *ui_scale);
            }
            if let Some((input, cursor)) = console.prompt() {
                text::draw_console(&mut canvas, font, input, cursor, *ui_scale);
            }
        });
        if let Err(err) = result {
            log(&err.to_string());
            self.signal.stop();
        }
    }
}

fn template(text: &str, default: &str) -> Option<Template> {
    let text = if text.is_empty() { default } else { text };
    Template::parse(text)
        .map_err(|err| log(&format!("{err}: {text}")))
        .ok()
}

/// Reads all of stdin, for `-` image data.
pub fn read_stdin() -> std::io::Result<Arc<[u8]>> {
    let mut data = Vec::new();
    std::io::stdin().read_to_end(&mut data)?;
    Ok(data.into())
}
