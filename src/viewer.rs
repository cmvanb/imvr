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
        since.checked_add(duration.saturating_sub(self.elapsed))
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

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::SystemTime;

    use ::image::codecs::gif::GifEncoder;
    use ::image::{Delay, Rgba, RgbaImage};
    use tempfile::TempDir;

    use super::*;
    use crate::keys::Modifiers;
    use crate::text::FontSpec;
    use crate::types::{Rgb, ScalingMode};

    const RED: Rgb = Rgb { r: 255, g: 0, b: 0 };
    const LIME: Rgb = Rgb { r: 0, g: 255, b: 0 };
    const BLUE: Rgb = Rgb { r: 0, g: 0, b: 255 };
    const WHITE: Rgb = Rgb {
        r: 255,
        g: 255,
        b: 255,
    };
    const YELLOW: Rgb = Rgb {
        r: 255,
        g: 255,
        b: 0,
    };
    const BLACK: Rgb = Rgb { r: 0, g: 0, b: 0 };

    // A 64x64 image fitted into this window is scaled by 1.5 to 96x96 and
    // spans x 16..112. At actual size it spans x 32..96, y 16..80.
    const WIDTH: u32 = 128;
    const HEIGHT: u32 = 96;

    fn rgba(color: Rgb) -> Rgba<u8> {
        Rgba([color.r, color.g, color.b, 255])
    }

    struct Fixture {
        _dir: TempDir,
        path: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().canonicalize().unwrap();
            Self { _dir: dir, path }
        }

        fn save(&self, name: &str, image: &RgbaImage) -> PathBuf {
            let path = self.path.join(name);
            image.save(&path).unwrap();
            path
        }

        fn png(&self, name: &str, color: Rgb) -> PathBuf {
            self.save(name, &RgbaImage::from_pixel(64, 64, rgba(color)))
        }

        /// `a1.png` to `a5.png`: red, lime, blue, white, yellow. Written in
        /// reverse so the playlist has to sort them.
        fn five(&self) -> Vec<PathBuf> {
            let colors = [RED, LIME, BLUE, WHITE, YELLOW];
            let mut paths: Vec<PathBuf> = (1..=5)
                .rev()
                .map(|i| self.png(&format!("a{i}.png"), colors[i - 1]))
                .collect();
            paths.reverse();
            paths
        }

        /// 64x64, the left half red and the right half blue.
        fn split(&self) -> PathBuf {
            let image = RgbaImage::from_fn(64, 64, |x, _| rgba(if x < 32 { RED } else { BLUE }));
            self.save("split.png", &image)
        }

        fn gif(&self, frames: &[(Rgb, u32)]) -> PathBuf {
            let frames = frames.iter().map(|&(color, ms)| {
                ::image::Frame::from_parts(
                    RgbaImage::from_pixel(64, 64, rgba(color)),
                    0,
                    0,
                    Delay::from_numer_denom_ms(ms, 1),
                )
            });
            let mut bytes = Vec::new();
            GifEncoder::new(&mut bytes).encode_frames(frames).unwrap();
            let path = self.path.join("anim.gif");
            std::fs::write(&path, bytes).unwrap();
            path
        }
    }

    fn startup(paths: &[&Path]) -> Startup {
        let mut playlist = Playlist::new();
        for path in paths {
            playlist.add(path, Recursion::from(false));
        }
        Startup {
            options: Options::default(),
            aliases: Vec::new(),
            binds: Binds::with_defaults(),
            playlist,
            start: None,
            commands: Vec::new(),
            stdin_data: None,
            paths_from_stdin: false,
        }
    }

    fn key(keysym: &str, text: &str) -> KeyPress {
        KeyPress {
            keycode: 36,
            keysym: keysym.to_owned(),
            text: text.to_owned(),
            modifiers: Modifiers::default(),
            repeats: true,
        }
    }

    /// Plays the event loop's part: carries out effects, steps the clock
    /// from deadline to deadline, and draws only after a redraw request.
    struct Harness {
        viewer: Viewer,
        now: Instant,
        title: String,
        frame: Vec<u8>,
        redraw: bool,
        hold_loads: bool,
        held: Vec<(RequestId, Source)>,
        effects: Vec<Effect>,
    }

    impl Harness {
        fn open(startup: Startup) -> Self {
            Self::with_font(startup, None)
        }

        fn with_font(startup: Startup, font: Option<Font>) -> Self {
            let now = Instant::now();
            let viewer = Viewer::new(startup, Size::new(WIDTH, HEIGHT), font, 4242, now);
            let mut h = Self {
                viewer,
                now,
                title: String::new(),
                frame: vec![0; (WIDTH * HEIGHT * 4) as usize],
                redraw: false,
                hold_loads: false,
                held: Vec::new(),
                effects: Vec::new(),
            };
            h.viewer.start(now);
            h.settle();
            h
        }

        /// Decodes each load at once, unless loads are held.
        fn settle(&mut self) {
            for _ in 0..100 {
                let effects = self.viewer.take_effects();
                if effects.is_empty() {
                    return;
                }
                for effect in effects {
                    match effect {
                        Effect::Load { id, source } if self.hold_loads => {
                            self.held.push((id, source));
                        }
                        Effect::Load { id, source } => {
                            let result = source.decode();
                            self.viewer.loaded(Loaded { id, result }, self.now);
                        }
                        Effect::SetTitle(title) => self.title = title,
                        Effect::Redraw => self.redraw = true,
                        other => self.effects.push(other),
                    }
                }
            }
            panic!("effects never settled");
        }

        /// Finishes the oldest held load.
        fn deliver(&mut self) {
            let (id, source) = self.held.remove(0);
            let result = source.decode();
            self.viewer.loaded(Loaded { id, result }, self.now);
            self.settle();
        }

        fn send(&mut self, command: &str) {
            self.viewer.command(command, self.now);
            self.settle();
        }

        fn press(&mut self, key: &KeyPress) {
            self.viewer.key_pressed(key.clone(), self.now);
            self.settle();
        }

        fn release(&mut self, key: &KeyPress) {
            self.viewer.key_released(key.keycode);
            self.settle();
        }

        fn tap(&mut self, keysym: &str, text: &str) {
            let key = key(keysym, text);
            self.press(&key);
            self.release(&key);
        }

        /// Fires every deadline up to `now + by` at its own instant.
        fn advance(&mut self, by: Duration) {
            let end = self.now + by;
            for _ in 0..10_000 {
                match self.viewer.deadline().filter(|&due| due <= end) {
                    Some(due) => {
                        self.now = self.now.max(due);
                        self.viewer.tick(self.now);
                        self.settle();
                    }
                    None => {
                        self.now = end;
                        return;
                    }
                }
            }
            panic!("deadline never moved past {end:?}");
        }

        fn pixel(&mut self, x: u32, y: u32) -> Rgb {
            let stride = WIDTH as usize * 4;
            let mut canvas = Canvas::new(&mut self.frame, WIDTH, HEIGHT, stride).unwrap();
            if std::mem::take(&mut self.redraw) {
                self.viewer.render(&mut canvas, self.now);
            }
            canvas.pixel(x, y)
        }

        /// The `[index/count]` part of the title.
        fn position(&self) -> &str {
            self.title.split(' ').nth(2).unwrap_or_default()
        }

        fn take(&mut self) -> Vec<Effect> {
            std::mem::take(&mut self.effects)
        }

        fn quit_requested(&mut self) -> bool {
            self.take().iter().any(|e| matches!(e, Effect::Quit))
        }
    }

    #[test]
    fn opens_a_directory_sorted_and_fitted() {
        let fx = Fixture::new();
        let paths = fx.five();
        let mut h = Harness::open(startup(&[&fx.path]));

        let expected = format!(
            "imvr - [1/5] [64x64] [150%] {} [scale to fit]",
            paths[0].display()
        );
        assert_eq!(h.title, expected);
        assert_eq!(h.pixel(64, 48), RED);
    }

    #[test]
    fn navigation_commands_move_the_selection_and_wrap() {
        let fx = Fixture::new();
        fx.five();
        let mut h = Harness::open(startup(&[&fx.path]));

        h.send("next 2");
        assert_eq!((h.pixel(64, 48), h.position()), (BLUE, "[3/5]"));
        h.send("goto -1");
        assert_eq!((h.pixel(64, 48), h.position()), (YELLOW, "[5/5]"));
        h.send("next");
        assert_eq!((h.pixel(64, 48), h.position()), (RED, "[1/5]"));
        h.send("p");
        assert_eq!((h.pixel(64, 48), h.position()), (YELLOW, "[5/5]"));
        assert!(!h.quit_requested());
    }

    #[test]
    fn scaling_and_zoom_show_in_the_title() {
        let fx = Fixture::new();
        fx.five();
        let mut h = Harness::open(startup(&[&fx.path]));

        h.send("scaling none");
        assert!(h.title.contains(" [100%] "), "{}", h.title);
        assert!(h.title.ends_with(" [actual size]"), "{}", h.title);
        h.send("zoom 10");
        // Ten 4% steps: 1.04^10 = 1.480.
        assert!(h.title.contains(" [148%] "), "{}", h.title);
        h.send("zoom actual");
        assert!(h.title.contains(" [100%] "), "{}", h.title);
    }

    #[test]
    fn closing_after_prev_selects_the_previous_image() {
        let fx = Fixture::new();
        fx.five();
        let mut h = Harness::open(startup(&[&fx.path]));
        h.send("prev");

        h.send("close");

        assert_eq!((h.pixel(64, 48), h.position()), (WHITE, "[4/4]"));
    }

    #[test]
    fn open_appends_a_path_and_keeps_the_selection() {
        let fx = Fixture::new();
        let paths = fx.five();
        let mut h = Harness::open(startup(&[&paths[0], &paths[1]]));
        h.send("next");

        h.send(&format!("open {}", paths[4].display()));

        assert_eq!(h.position(), "[2/3]");
        assert_eq!(h.viewer.open_files()[2], paths[4].display().to_string());
    }

    #[test]
    fn fullscreen_command_asks_the_window() {
        let fx = Fixture::new();
        let mut h = Harness::open(startup(&[&fx.png("a.png", RED)]));

        h.send("fullscreen");

        let effects = h.take();
        assert!(
            matches!(effects[..], [Effect::ToggleFullscreen]),
            "{effects:?}"
        );
    }

    #[test]
    fn scaling_full_fits_the_image_to_the_window() {
        let fx = Fixture::new();
        let mut s = startup(&[&fx.png("a.png", RED)]);
        s.options.scaling_mode = ScalingMode::None;
        let mut h = Harness::open(s);
        assert_eq!(h.pixel(20, 48), BLACK);

        h.send("scaling full");

        assert_eq!(h.pixel(64, 48), RED);
        assert_eq!(h.pixel(20, 48), RED);
        assert_eq!(h.pixel(8, 48), BLACK);
    }

    #[test]
    fn background_command_colors_around_the_image() {
        let fx = Fixture::new();
        let mut h = Harness::open(startup(&[&fx.png("a.png", RED)]));

        h.send("background 00ff00");
        h.send("scaling none");

        assert_eq!(h.pixel(1, 1), LIME);
        assert_eq!(h.pixel(64, 48), RED);
    }

    #[test]
    fn overlay_darkens_the_top_edge() {
        let fx = Fixture::new();
        let font = Font::load(&FontSpec::default()).unwrap();
        let mut h = Harness::with_font(startup(&[&fx.png("a.png", RED)]), Some(font));
        h.send("background 00ff00");
        h.send("scaling none");
        assert_eq!(h.pixel(2, 2), LIME);

        h.send("overlay");

        // Black at the default alpha of 195 keeps 60/255 of the lime.
        assert_eq!(h.pixel(2, 2), Rgb { r: 0, g: 60, b: 0 });
    }

    #[test]
    fn exec_passes_imvr_variables() {
        let fx = Fixture::new();
        let paths = fx.five();
        let mut h = Harness::open(startup(&[&fx.path]));
        h.send("scaling none");

        h.send("exec echo \"$imvr_current_index\" > out");

        let effects = h.take();
        let [Effect::Exec { command, env }] = &effects[..] else {
            panic!("{effects:?}");
        };
        assert_eq!(command, "echo \"$imvr_current_index\" > out");
        let current_file = paths[0].display().to_string();
        for (name, value) in [
            ("imvr_current_index", "1"),
            ("imvr_file_count", "5"),
            ("imvr_scaling_mode", "actual size"),
            ("imvr_current_file", &current_file),
            ("imvr_pid", "4242"),
        ] {
            assert!(env.contains(&(name, value.to_owned())), "{name} in {env:?}");
        }
    }

    #[test]
    fn bind_command_rebinds_a_key() {
        let fx = Fixture::new();
        fx.five();
        let mut h = Harness::open(startup(&[&fx.path]));

        h.send("bind x next");
        h.tap("x", "x");

        assert_eq!(h.position(), "[2/5]");
    }

    #[test]
    fn console_runs_a_typed_command() {
        let fx = Fixture::new();
        fx.five();
        let mut h = Harness::open(startup(&[&fx.path]));
        h.send("goto 3");

        h.tap("colon", ":");
        for c in "goto 1".chars() {
            let keysym = if c == ' ' {
                "space".into()
            } else {
                c.to_string()
            };
            h.tap(&keysym, &c.to_string());
        }
        assert_eq!(
            h.position(),
            "[3/5]",
            "typed keys reach the console, not binds"
        );
        h.tap("Return", "\r");

        assert_eq!(h.position(), "[1/5]");
    }

    #[test]
    fn quit_command_quits() {
        let fx = Fixture::new();
        let mut h = Harness::open(startup(&[&fx.png("a.png", RED)]));
        assert!(!h.quit_requested());

        h.send("quit");

        assert!(h.quit_requested());
    }

    #[test]
    fn start_option_selects_by_index() {
        let fx = Fixture::new();
        let paths = fx.five();
        let mut s = startup(&[&fx.path]);
        s.start = Some("3".to_owned());
        s.options.scaling_mode = ScalingMode::None;

        let h = Harness::open(s);

        let expected = format!(
            "imvr - [3/5] [64x64] [100%] {} [actual size]",
            paths[2].display()
        );
        assert_eq!(h.title, expected);
    }

    #[test]
    fn start_at_the_first_image_shows_it() {
        let fx = Fixture::new();
        fx.five();
        let mut s = startup(&[&fx.path]);
        s.start = Some("1".to_owned());

        let mut h = Harness::open(s);

        assert_eq!(h.pixel(64, 48), RED);
    }

    #[test]
    fn without_loop_input_moving_past_the_last_image_quits() {
        let fx = Fixture::new();
        fx.five();
        let mut s = startup(&[&fx.path]);
        s.options.loop_input = false;
        let mut h = Harness::open(s);

        h.send("goto -1");
        assert!(!h.quit_requested());
        h.send("next");

        assert!(h.quit_requested());
    }

    #[test]
    fn open_files_lists_the_entries_left() {
        let fx = Fixture::new();
        let paths = fx.five();
        let mut h = Harness::open(startup(&[&paths[0], &paths[1]]));

        h.send("close");

        assert_eq!(h.viewer.open_files(), [paths[1].display().to_string()]);
    }

    #[test]
    fn slideshow_steps_each_duration_and_pauses() {
        let fx = Fixture::new();
        fx.five();
        let mut s = startup(&[&fx.path]);
        s.options.slideshow_duration = 1.0;
        let mut h = Harness::open(s);

        h.advance(Duration::from_millis(2600));
        assert_eq!(h.position(), "[3/5]");

        h.send("toggle_playing");
        h.advance(Duration::from_secs(10));
        assert_eq!(h.position(), "[3/5]", "paused slideshow kept stepping");

        h.send("toggle_playing");
        h.advance(Duration::from_millis(399));
        assert_eq!(
            h.position(),
            "[3/5]",
            "resumed slideshow lost the time shown"
        );
        h.advance(Duration::from_millis(1));
        assert_eq!(h.position(), "[4/5]");
    }

    #[test]
    fn slideshow_longer_than_the_clock_can_reach_never_steps() {
        let fx = Fixture::new();
        fx.five();
        let mut s = startup(&[&fx.path]);
        s.options.slideshow_duration = 1e19;
        let mut h = Harness::open(s);

        h.advance(Duration::from_secs(60));
        assert_eq!(h.position(), "[1/5]");
    }

    #[test]
    fn paths_from_stdin_fill_the_playlist() {
        let fx = Fixture::new();
        let paths = fx.five();
        let mut s = startup(&[]);
        s.paths_from_stdin = true;
        let mut h = Harness::open(s);

        h.viewer.path_arrived(paths[1].clone(), h.now);
        h.viewer.path_arrived(paths[3].clone(), h.now);
        h.viewer.paths_complete(h.now);
        h.settle();

        let expected = format!(
            "imvr - [1/2] [64x64] [150%] {} [scale to fit]",
            paths[1].display()
        );
        assert_eq!(h.title, expected);
        assert_eq!(h.pixel(64, 48), LIME);
    }

    #[test]
    fn image_data_from_stdin_is_shown() {
        let fx = Fixture::new();
        let blue = fx.png("blue.png", BLUE);
        let mut s = startup(&[Path::new("-")]);
        s.stdin_data = Some(std::fs::read(blue).unwrap().into());

        let mut h = Harness::open(s);

        assert_eq!(h.title, "imvr - [1/1] [64x64] [150%] - [scale to fit]");
        assert_eq!(h.pixel(64, 48), BLUE);
    }

    #[test]
    fn flip_and_rotate_turn_the_image() {
        let fx = Fixture::new();
        let mut h = Harness::open(startup(&[&fx.split()]));
        assert_eq!(h.pixel(40, 48), RED);

        h.send("flip horizontal");
        assert_eq!(h.pixel(40, 48), BLUE);

        h.send("rotate by 180");
        assert_eq!(h.pixel(40, 48), RED);
    }

    #[test]
    fn changed_file_reloads_and_keeps_the_view() {
        let fx = Fixture::new();
        let path = fx.png("a.png", RED);
        let mut h = Harness::open(startup(&[&path]));
        h.send("zoom 10");
        assert_eq!(h.pixel(64, 48), RED);

        fx.png("a.png", LIME);
        let later = SystemTime::now() + Duration::from_secs(10);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(later)
            .unwrap();
        h.viewer.poll_modified();
        h.settle();

        assert_eq!(h.pixel(64, 48), LIME);
        assert!(h.title.contains(" [222%] "), "{}", h.title);
    }

    #[test]
    fn result_for_an_image_moved_past_is_ignored() {
        let fx = Fixture::new();
        fx.five();
        let mut h = Harness::open(startup(&[&fx.path]));
        h.hold_loads = true;
        h.send("next");
        h.send("next");

        h.deliver();
        assert_eq!((h.pixel(64, 48), h.position()), (RED, "[3/5]"));

        h.deliver();
        assert_eq!(h.pixel(64, 48), BLUE);
    }

    /// Pixels on the middle row that are neither pure red nor pure blue.
    fn blended(h: &mut Harness) -> usize {
        (0..WIDTH)
            .map(|x| h.pixel(x, HEIGHT / 2))
            .filter(|&p| p != RED && p != BLUE && p != BLACK)
            .count()
    }

    #[test]
    fn svg_edge_stays_sharp_when_enlarged_and_zoomed() {
        let fx = Fixture::new();
        let svg = fx.path.join("split.svg");
        std::fs::write(
            &svg,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="2" height="4" fill="red"/><rect x="2" width="2" height="4" fill="blue"/></svg>"#,
        )
        .unwrap();
        let mut h = Harness::open(startup(&[&svg]));
        assert_eq!((h.pixel(20, 48), h.pixel(108, 48)), (RED, BLUE));
        assert!(blended(&mut h) <= 1, "{} blended pixels", blended(&mut h));

        h.send("zoom 30");

        assert!(blended(&mut h) <= 1, "{} blended pixels", blended(&mut h));
    }

    #[test]
    fn animation_plays_pauses_and_steps() {
        let fx = Fixture::new();
        let mut h = Harness::open(startup(&[&fx.gif(&[(RED, 500), (BLUE, 500)])]));
        assert_eq!(h.pixel(64, 48), RED);

        h.advance(Duration::from_millis(499));
        assert_eq!(h.pixel(64, 48), RED);
        h.advance(Duration::from_millis(1));
        assert_eq!(h.pixel(64, 48), BLUE);

        h.send("toggle_playing");
        h.advance(Duration::from_secs(5));
        assert_eq!(h.pixel(64, 48), BLUE, "paused animation kept playing");

        h.send("next_frame");
        assert_eq!(h.pixel(64, 48), RED);
        h.advance(Duration::from_secs(5));
        assert_eq!(h.pixel(64, 48), RED, "next_frame resumed playback");
    }

    /// Forty images with `j` bound to `next`, repeating after 600 ms every
    /// 40 ms.
    fn repeating() -> (Fixture, Harness) {
        let fx = Fixture::new();
        for i in 0..40 {
            let image = RgbaImage::from_pixel(1, 1, rgba(RED));
            fx.save(&format!("{i:02}.png"), &image);
        }
        let mut s = startup(&[&fx.path]);
        s.binds = Binds::default();
        s.binds.bind("j", "next").unwrap();
        let mut h = Harness::open(s);
        h.viewer.set_repeat_rate(RepeatRate::Enabled {
            delay: Duration::from_millis(600),
            interval: Duration::from_millis(40),
        });
        (fx, h)
    }

    #[test]
    fn held_key_repeats_at_the_compositor_rate_until_released() {
        let (_fx, mut h) = repeating();
        let j = key("j", "j");

        h.press(&j);
        h.advance(Duration::from_millis(1500));
        // The press, then repeats at 600 ms, 640 ms, and so on to 1480 ms.
        assert_eq!(h.position(), "[25/40]");

        h.release(&j);
        h.advance(Duration::from_secs(3));
        assert_eq!(h.position(), "[25/40]");
    }

    #[test]
    fn tapped_key_never_repeats() {
        let (_fx, mut h) = repeating();

        h.tap("j", "j");
        h.advance(Duration::from_secs(5));

        assert_eq!(h.position(), "[2/40]");
    }

    #[test]
    fn losing_focus_while_a_key_is_held_stops_the_repeat() {
        let (_fx, mut h) = repeating();

        h.press(&key("j", "j"));
        h.viewer.keyboard_left();
        h.advance(Duration::from_secs(5));

        assert_eq!(h.position(), "[2/40]");
    }
}
