//! What the viewer shows and does, without the window, threads, or clock.
//!
//! Inputs are method calls that carry the time they happen at. Outputs are
//! [`Effect`]s for the event loop to carry out, the next [`Viewer::deadline`]
//! for it to wake at, and [`Viewer::render`].

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::command::{Close, Command, Parser, Rotate, Setting, Zoom};
use crate::config::Options;
use crate::console::{Console, KeyOutcome};
use crate::expand::{self, EXPAND_ERROR_TEXT, Snapshot, Template};
use crate::image::{Image, Loaded, RequestId, Source};
use crate::keys::{self, Binds, KeyPress};
use crate::playlist::{Arrival, Entry, Playlist, Recursion, StartOutcome};
use crate::render::{self, Canvas, Texture};
use crate::repeat::{KeyRepeat, RepeatRate};
use crate::text::{self, Font, Overlay, OverlayPosition};
use crate::viewport::{Size, Viewport, ZoomAnchor};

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
}

/// Something the viewer asks the event loop to do, in the order it decided.
#[derive(Debug)]
pub enum Effect {
    /// Decode `source` and pass the result to [`Viewer::loaded`] as `id`.
    Load {
        id: RequestId,
        source: Source,
    },
    SetTitle(String),
    Redraw,
    /// The compositor owns the fullscreen state, so the viewer asks for a
    /// flip instead of keeping a copy that can go stale.
    ToggleFullscreen,
    /// Run `sh -c command` with `env` added, without waiting for it.
    Exec {
        command: String,
        env: Vec<(&'static str, String)>,
    },
    /// One line for stderr.
    Log(String),
    Quit,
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
    fn new(image: Image) -> Self {
        let texture = Texture::new(&image.frames()[0].bitmap);
        Self {
            image,
            frame: 0,
            texture,
        }
    }

    fn size(&self) -> Size {
        self.texture.size()
    }

    fn is_animated(&self) -> bool {
        self.image.frames().len() > 1
    }

    fn delay(&self) -> Duration {
        self.image.frames()[self.frame].delay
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

/// Seconds shown per image, and how long the current image has been shown.
/// `running_since` is set exactly while playing.
struct Slideshow {
    duration: f64,
    elapsed: Duration,
    running_since: Option<Instant>,
}

impl Slideshow {
    fn elapsed(&self, now: Instant) -> Duration {
        self.elapsed + self.running_since.map_or(Duration::ZERO, |t| now - t)
    }

    fn set_playing(&mut self, playing: bool, now: Instant) {
        if playing {
            self.running_since.get_or_insert(now);
        } else if let Some(since) = self.running_since.take() {
            self.elapsed += now - since;
        }
    }

    fn restart(&mut self, playing: bool, now: Instant) {
        self.elapsed = Duration::ZERO;
        self.running_since = playing.then_some(now);
    }

    fn due(&self) -> Option<Instant> {
        let since = self.running_since?;
        if self.duration <= 0.0 {
            return None;
        }
        let duration = Duration::try_from_secs_f64(self.duration).ok()?;
        Some(since + duration.saturating_sub(self.elapsed))
    }
}

pub struct Viewer {
    options: Options,
    parser: Parser,
    binds: Binds,
    console: Console,
    repeat: KeyRepeat,
    playlist: Playlist,
    next_request: RequestId,
    pending: Option<(RequestId, LoadKind)>,
    stdin_data: Option<Arc<[u8]>>,
    paths_from_stdin: bool,
    start: Option<String>,
    commands: Vec<String>,
    shown: Option<Shown>,
    viewport: Viewport,
    playing: bool,
    frame_due: Option<Instant>,
    slideshow: Slideshow,
    title: Option<Template>,
    overlay_text: Option<Template>,
    font: Option<Font>,
    ui_scale: u32,
    pid: u32,
    effects: Vec<Effect>,
}

impl Viewer {
    /// `window` is the drawable size. `pid` names this process in `$imvr_pid`.
    pub fn new(startup: Startup, window: Size, font: Option<Font>, pid: u32, now: Instant) -> Self {
        let options = startup.options;
        let mut parser = Parser::new();
        for (name, target) in &startup.aliases {
            parser.add_alias(name, target);
        }
        let mut viewport = Viewport::new(window);
        viewport.set_pan_factor(options.initial_pan.x, options.initial_pan.y);
        let mut effects = Vec::new();
        let title = template(&options.title_text, &mut effects);
        let overlay_text = template(&options.overlay_text, &mut effects);
        Self {
            slideshow: Slideshow {
                duration: options.slideshow_duration,
                elapsed: Duration::ZERO,
                running_since: Some(now),
            },
            options,
            parser,
            binds: startup.binds,
            console: Console::default(),
            repeat: KeyRepeat::new(RepeatRate::Disabled),
            playlist: startup.playlist,
            next_request: RequestId::default(),
            pending: None,
            stdin_data: startup.stdin_data,
            paths_from_stdin: startup.paths_from_stdin,
            start: startup.start,
            commands: startup.commands,
            shown: None,
            viewport,
            playing: true,
            frame_due: None,
            title,
            overlay_text,
            font,
            ui_scale: 1,
            pid,
            effects,
        }
    }

    /// Selects the `-n` image and runs the `-c` commands.
    pub fn start(&mut self, now: Instant) {
        self.select_start(if self.paths_from_stdin {
            Arrival::Streaming
        } else {
            Arrival::Complete
        });
        for command in std::mem::take(&mut self.commands) {
            self.run_command(&command, now);
        }
        self.refresh(now);
    }

    pub fn command(&mut self, text: &str, now: Instant) {
        self.run_command(text, now);
        self.refresh(now);
    }

    pub fn key_pressed(&mut self, press: KeyPress, now: Instant) {
        self.repeat.press(press.clone(), now);
        self.on_key(&press, now);
        self.refresh(now);
    }

    /// A repeat sent by a compositor that repeats keys itself.
    pub fn key_repeated(&mut self, press: &KeyPress, now: Instant) {
        self.on_key(press, now);
        self.refresh(now);
    }

    pub fn key_released(&mut self, keycode: u32) {
        self.repeat.release(keycode);
    }

    pub fn keyboard_left(&mut self) {
        self.repeat.leave();
    }

    pub fn set_repeat_rate(&mut self, rate: RepeatRate) {
        self.repeat.set_rate(rate);
    }

    pub fn resized(&mut self, window: Size, ui_scale: u32, now: Instant) {
        let image = self.image_size();
        self.viewport
            .resize(window, image, self.options.scaling_mode);
        self.ui_scale = ui_scale;
        self.refresh(now);
    }

    pub fn dragged(&mut self, dx: i32, dy: i32, now: Instant) {
        if let Some(image) = self.image_size() {
            self.viewport.pan(dx, dy, image);
        }
        self.refresh(now);
    }

    pub fn scrolled(&mut self, x: f64, y: f64, dy: f64, now: Instant) {
        if let Some(image) = self.image_size() {
            self.viewport
                .zoom(image, ZoomAnchor::Point { x, y }, -dy as i32);
        }
        self.refresh(now);
    }

    /// Takes a decode result. Only the newest request's result counts.
    pub fn loaded(&mut self, loaded: Loaded, now: Instant) {
        let Some((id, kind)) = self.pending else {
            return;
        };
        if loaded.id != id {
            return;
        }
        self.pending = None;
        match loaded.result {
            Ok(image) => {
                let shown = Shown::new(image);
                let size = shown.size();
                self.shown = Some(shown);
                if kind == LoadKind::New {
                    self.viewport.rescale(size, self.options.scaling_mode);
                    self.playing = true;
                    self.slideshow.set_playing(true, now);
                }
                self.schedule_frame(now);
            }
            Err(err) => {
                match self.playlist.current() {
                    Some(Entry::Stdin) => {
                        self.stdin_data = None;
                        self.log("failed to load image from stdin".to_owned());
                    }
                    Some(Entry::File(path)) => {
                        let message = format!(
                            "failed to open {}: {:#}",
                            path.display(),
                            anyhow::Error::from(err)
                        );
                        self.log(message);
                    }
                    None => {}
                }
                self.playlist.remove(self.playlist.index());
            }
        }
        self.refresh(now);
    }

    /// A playlist path read from stdin.
    pub fn path_arrived(&mut self, path: PathBuf, now: Instant) {
        self.playlist
            .add(path, Recursion::from(self.options.recursive));
        self.select_start(Arrival::Streaming);
        self.refresh(now);
    }

    /// Stdin closed: no more playlist paths will arrive.
    pub fn paths_complete(&mut self, now: Instant) {
        self.select_start(Arrival::Complete);
        self.refresh(now);
    }

    /// Reloads the shown file if it changed on disk.
    pub fn poll_modified(&mut self) {
        if self.playlist.poll_modified() {
            self.load_current(LoadKind::Reload);
        }
    }

    /// Runs every timed event due at `now`, each at most once.
    pub fn tick(&mut self, now: Instant) {
        if let Some(press) = self.repeat.poll(now).cloned() {
            self.on_key(&press, now);
            self.refresh(now);
        }
        if self.frame_due.is_some_and(|due| due <= now) {
            if let Some(shown) = &mut self.shown {
                shown.advance();
            }
            self.schedule_frame(now);
            self.effects.push(Effect::Redraw);
        }
        if self.slideshow.due().is_some_and(|due| due <= now) {
            self.playlist.step(1);
            self.viewport.reset_transform();
            self.restart_slideshow(now);
            self.refresh(now);
        }
    }

    /// When [`Viewer::tick`] next has something to do.
    pub fn deadline(&self) -> Option<Instant> {
        [self.repeat.deadline(), self.frame_due, self.slideshow.due()]
            .into_iter()
            .flatten()
            .min()
    }

    pub fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }

    /// Draws the image, the overlay, and the console prompt.
    pub fn render(&self, canvas: &mut Canvas, now: Instant) {
        let options = &self.options;
        match self.shown.as_ref().and_then(|s| s.image.vector()) {
            Some(tree) => render::draw_vector(canvas, &self.viewport, tree, options.background),
            None => render::draw(
                canvas,
                &self.viewport,
                self.shown.as_ref().map(|s| &s.texture),
                options.background,
                options.upscaling_method,
            ),
        }
        let Some(font) = &self.font else { return };
        if options.overlay {
            let text = self.expand(self.overlay_text.as_ref(), now);
            let overlay = Overlay {
                text: &text,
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
            text::draw_overlay(canvas, font, &overlay, self.ui_scale);
        }
        if let Some((input, cursor)) = self.console.prompt() {
            text::draw_console(canvas, font, input, cursor, self.ui_scale);
        }
    }

    /// The playlist entries still open, for `-l`.
    pub fn open_files(&self) -> Vec<String> {
        self.playlist
            .entries()
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    fn log(&mut self, message: String) {
        self.effects.push(Effect::Log(message));
    }

    /// Selects the `-n` image once it can be found, logging when it never can.
    fn select_start(&mut self, arrival: Arrival) {
        let Some(spec) = &self.start else { return };
        match self.playlist.select_start(spec, arrival) {
            StartOutcome::Pending => return,
            StartOutcome::Selected => {}
            StartOutcome::Invalid => {
                let message = format!("invalid starting image: {spec}");
                self.log(message);
            }
        }
        self.start = None;
    }

    /// Follows up on any state change: quits once a non-looping playlist
    /// wraps, loads a newly selected image, updates the title, and redraws.
    fn refresh(&mut self, now: Instant) {
        if !self.options.loop_input && self.playlist.wrapped() {
            self.effects.push(Effect::Quit);
            return;
        }
        while self.playlist.take_changed() {
            self.load_current(LoadKind::New);
        }
        let title = self.expand(self.title.as_ref(), now);
        self.effects.push(Effect::SetTitle(title));
        self.effects.push(Effect::Redraw);
    }

    fn load_current(&mut self, kind: LoadKind) {
        let source = match self.playlist.current() {
            None => {
                self.pending = None;
                self.shown = None;
                self.frame_due = None;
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
        let id = self.next_request;
        self.next_request = id.next();
        self.pending = Some((id, kind));
        self.effects.push(Effect::Load { id, source });
    }

    fn on_key(&mut self, press: &KeyPress, now: Instant) {
        let description = keys::describe_key(press.modifiers, &press.keysym);
        if self.console.prompt().is_some() {
            match self.console.key(description.as_deref().unwrap_or("")) {
                KeyOutcome::Submit(line) => self.run_command(&line, now),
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
        if let Some(commands) = self.binds.handle_key(&description) {
            let commands = commands.to_vec();
            for command in commands {
                self.run_command(&command, now);
            }
        }
    }

    fn schedule_frame(&mut self, now: Instant) {
        self.frame_due = self
            .shown
            .as_ref()
            .filter(|shown| self.playing && shown.is_animated() && !shown.delay().is_zero())
            .map(|shown| now + shown.delay());
    }

    fn restart_slideshow(&mut self, now: Instant) {
        self.slideshow.restart(self.playing, now);
    }

    fn image_size(&self) -> Option<Size> {
        self.shown.as_ref().map(Shown::size)
    }

    /// Runs one command, logging it if it does not parse.
    fn run_command(&mut self, text: &str, now: Instant) {
        match self.parser.parse(text) {
            Ok(command) => self.execute(command, now),
            Err(err) => self.log(format!("{err}: {}", text.trim())),
        }
    }

    fn execute(&mut self, command: Command, now: Instant) {
        let image = self.image_size();
        match command {
            Command::Quit => self.effects.push(Effect::Quit),
            Command::Pan { x, y } => {
                if let Some(image) = image {
                    self.viewport.pan(x, y, image);
                }
            }
            Command::Next(n) => self.navigate(|p| p.step(n), now),
            Command::Prev(n) => self.navigate(|p| p.step(n.saturating_neg()), now),
            Command::Goto(i) => self.navigate(|p| p.goto(i), now),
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
            Command::Flip(axis) => self.viewport.flip(axis),
            Command::Open { recursive, paths } => {
                let file = self.current_file();
                match expand::expand_words(&paths, &self.snapshot(&file, now)) {
                    Ok(words) => {
                        let recursion = Recursion::from(recursive || self.options.recursive);
                        for word in words {
                            self.playlist.add(word, recursion);
                        }
                    }
                    Err(err) => self.log(err.to_string()),
                }
            }
            Command::Close(close) => {
                match close {
                    Close::Current => self.playlist.remove(self.playlist.index()),
                    Close::Index(i) => self.playlist.remove(i),
                    Close::All => self.playlist.clear(),
                }
                self.restart_slideshow(now);
            }
            Command::Fullscreen => self.effects.push(Effect::ToggleFullscreen),
            Command::Overlay => self.options.overlay = !self.options.overlay,
            Command::Exec(command) => {
                let file = self.current_file();
                let env = self.snapshot(&file, now).vars().into();
                self.effects.push(Effect::Exec { command, env });
            }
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
                self.schedule_frame(now);
            }
            Command::TogglePlaying => {
                self.playing = !self.playing;
                self.schedule_frame(now);
                self.slideshow.set_playing(self.playing, now);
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
            }
            Command::Background(background) => self.options.background = background,
            Command::Bind { keys, commands } => {
                if let Err(err) = self.binds.bind(&keys, &commands) {
                    self.log(err.to_string());
                }
            }
        }
    }

    fn navigate(&mut self, select: impl FnOnce(&mut Playlist), now: Instant) {
        select(&mut self.playlist);
        self.viewport.reset_transform();
        self.restart_slideshow(now);
    }

    fn current_file(&self) -> String {
        self.playlist
            .current()
            .map(ToString::to_string)
            .unwrap_or_default()
    }

    fn snapshot<'a>(&self, current_file: &'a str, now: Instant) -> Snapshot<'a> {
        let size = self.image_size();
        Snapshot {
            pid: self.pid,
            current_file,
            scaling_mode: self.options.scaling_mode,
            loading: self.pending.is_some(),
            current_index: self.playlist.index(),
            file_count: self.playlist.entries().len(),
            width: size.map_or(0, |s| s.width),
            height: size.map_or(0, |s| s.height),
            scale: self.viewport.scale(),
            slideshow_duration: self.slideshow.duration,
            slideshow_elapsed: self.slideshow.elapsed(now).as_secs_f64(),
        }
    }

    fn expand(&self, template: Option<&Template>, now: Instant) -> String {
        let file = self.current_file();
        template
            .and_then(|t| t.expand(&self.snapshot(&file, now)).ok())
            .unwrap_or_else(|| EXPAND_ERROR_TEXT.to_owned())
    }
}

fn template(text: &str, effects: &mut Vec<Effect>) -> Option<Template> {
    Template::parse(text)
        .map_err(|err| effects.push(Effect::Log(format!("{err}: {text}"))))
        .ok()
}
