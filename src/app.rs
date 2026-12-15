//! The event loop: connects the window, the decoder thread, IPC, stdin, and
//! timers to the [`Viewer`], and carries out its effects.

use std::io::Read;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use calloop::channel::Event;
use calloop::signals::{Signal, Signals};
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, LoopHandle, LoopSignal, RegistrationToken};

use crate::image::Loader;
use crate::ipc;
use crate::render::Canvas;
use crate::text::Font;
use crate::viewer::{Effect, Startup, Viewer};
use crate::viewport::Size;
use crate::window::{Window, WindowApp, WindowEvent, WindowOptions};

/// Opens the window and runs until the user quits. Returns the playlist
/// entries still open, for `-l`.
pub fn run(startup: Startup, app_id: String) -> anyhow::Result<Vec<String>> {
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
        .map_err(|e| e.error)?;
    let window = Window::open(
        &WindowOptions {
            app_id,
            width: startup.options.width,
            height: startup.options.height,
            fullscreen: startup.options.fullscreen,
        },
        &handle,
    )?;

    let (loader, loaded) = Loader::spawn()?;
    handle
        .insert_source(loaded, |event, _, app: &mut App| {
            if let Event::Msg(loaded) = event {
                app.viewer.loaded(loaded, Instant::now());
                app.apply();
            }
        })
        .map_err(|e| e.error)?;

    let pid = std::process::id();
    let ipc = match ipc::Server::bind(&ipc::socket_path(pid)) {
        Ok((server, commands)) => {
            handle
                .insert_source(commands, |event, _, app: &mut App| {
                    if let Event::Msg(command) = event {
                        app.viewer.command(&command, Instant::now());
                        app.apply();
                    }
                })
                .map_err(|e| e.error)?;
            Some(server)
        }
        Err(err) => {
            log(&format!("{:#}", anyhow::Error::from(err)));
            None
        }
    };

    if startup.paths_from_stdin {
        let paths = crate::playlist::spawn_path_reader(std::io::stdin());
        handle
            .insert_source(paths, |event, _, app: &mut App| {
                match event {
                    Event::Msg(path) => app.viewer.path_arrived(path, Instant::now()),
                    Event::Closed => app.viewer.paths_complete(Instant::now()),
                }
                app.apply();
            })
            .map_err(|e| e.error)?;
    }

    handle
        .insert_source(
            Timer::from_duration(MODIFIED_POLL),
            |_, _, app: &mut App| {
                app.viewer.poll_modified();
                app.apply();
                TimeoutAction::ToDuration(MODIFIED_POLL)
            },
        )
        .map_err(|e| e.error)?;

    let font = Font::load(&startup.options.overlay_font)
        .map_err(|e| log(&e.to_string()))
        .ok();
    let (width, height) = window.size();
    let now = Instant::now();
    let mut viewer = Viewer::new(startup, Size::new(width, height), font, pid, now);
    viewer.start(now);
    let mut app = App {
        window,
        viewer,
        loader,
        handle,
        signal: event_loop.get_signal(),
        timer: None,
        _ipc: ipc,
    };
    app.apply();
    event_loop.run(None, &mut app, |_| {})?;
    Ok(app.viewer.open_files())
}

const MODIFIED_POLL: Duration = Duration::from_secs(1);

fn log(message: &str) {
    eprintln!("imvr: {message}");
}

struct App {
    window: Window,
    viewer: Viewer,
    loader: Loader,
    handle: LoopHandle<'static, App>,
    signal: LoopSignal,
    /// The one timer, due at the viewer's deadline.
    timer: Option<(Instant, RegistrationToken)>,
    _ipc: Option<ipc::Server>,
}

impl WindowApp for App {
    fn window(&mut self) -> &mut Window {
        &mut self.window
    }

    fn on_window_event(&mut self, event: WindowEvent) {
        let now = Instant::now();
        match event {
            WindowEvent::Redraw => return self.draw(),
            WindowEvent::Resized {
                width,
                height,
                scale,
            } => {
                let ui_scale = scale.factor().round().max(1.0) as u32;
                self.viewer.resized(Size::new(width, height), ui_scale, now);
            }
            WindowEvent::CloseRequested => return self.signal.stop(),
            WindowEvent::KeyPressed(press) => self.viewer.key_pressed(press, now),
            WindowEvent::KeyRepeated(press) => self.viewer.key_repeated(&press, now),
            WindowEvent::KeyReleased { keycode } => self.viewer.key_released(keycode),
            WindowEvent::KeyboardLeft => self.viewer.keyboard_left(),
            WindowEvent::RepeatRate(rate) => self.viewer.set_repeat_rate(rate),
            WindowEvent::Dragged { dx, dy } => self.viewer.dragged(dx, dy, now),
            WindowEvent::Scrolled { x, y, dy } => self.viewer.scrolled(x, y, dy, now),
        }
        self.apply();
    }
}

impl App {
    /// Carries out the viewer's effects, then moves the timer to its new
    /// deadline. Every event source ends here.
    fn apply(&mut self) {
        for effect in self.viewer.take_effects() {
            match effect {
                Effect::Load { id, source } => self.loader.request(id, source),
                Effect::SetTitle(title) => self.window.set_title(&title),
                Effect::Redraw => self.window.request_redraw(),
                Effect::ToggleFullscreen => {
                    let fullscreen = !self.window.is_fullscreen();
                    self.window.set_fullscreen(fullscreen);
                }
                Effect::Exec { command, env } => exec(&command, env),
                Effect::Log(message) => log(&message),
                Effect::Quit => self.signal.stop(),
            }
        }
        self.arm_timer();
    }

    fn arm_timer(&mut self) {
        let due = self.viewer.deadline();
        if self.timer.map(|(at, _)| at) == due {
            return;
        }
        if let Some((_, token)) = self.timer.take() {
            self.handle.remove(token);
        }
        let Some(due) = due else { return };
        let inserted =
            self.handle
                .insert_source(Timer::from_deadline(due), |_, _, app: &mut App| {
                    app.timer = None;
                    app.viewer.tick(Instant::now());
                    app.apply();
                    TimeoutAction::Drop
                });
        match inserted {
            Ok(token) => self.timer = Some((due, token)),
            Err(err) => log(&err.to_string()),
        }
    }

    fn draw(&mut self) {
        let now = Instant::now();
        let viewer = &self.viewer;
        let result = self.window.present(|frame| {
            match Canvas::new(frame.pixels, frame.width, frame.height, frame.stride) {
                Ok(mut canvas) => viewer.render(&mut canvas, now),
                Err(err) => log(&err.to_string()),
            }
        });
        if let Err(err) = result {
            log(&format!("{:#}", anyhow::Error::from(err)));
            self.signal.stop();
        }
    }
}

/// Runs a shell command without blocking the event loop.
fn exec(command: &str, env: Vec<(&'static str, String)>) {
    let spawned = std::process::Command::new("sh")
        .arg("-c")
        .arg(command)
        .envs(env)
        .stdin(Stdio::null())
        .spawn();
    match spawned {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(err) => log(&format!("exec failed: {err}")),
    }
}

/// Reads all of stdin, for `-` image data.
pub fn read_stdin() -> std::io::Result<Arc<[u8]>> {
    let mut data = Vec::new();
    std::io::stdin().read_to_end(&mut data)?;
    Ok(data.into())
}
