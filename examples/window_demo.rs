//! Opens a window filled with one color and prints every window event.
//!
//! Keys: `f` toggles fullscreen, `c` cycles the color, `q` quits.
//! Pass `--fullscreen` to start fullscreen.

use calloop::{EventLoop, LoopSignal};
use imvr::window::{Window, WindowApp, WindowEvent, WindowOptions};

const COLORS: [[u8; 4]; 3] = [[0, 0, 255, 255], [0, 255, 0, 255], [255, 0, 0, 255]];

struct Demo {
    window: Window,
    color: usize,
    signal: LoopSignal,
}

impl WindowApp for Demo {
    fn window(&mut self) -> &mut Window {
        &mut self.window
    }

    fn on_window_event(&mut self, event: WindowEvent) {
        match &event {
            WindowEvent::Redraw => {
                let color = COLORS[self.color];
                let result = self.window.present(|frame| {
                    for pixel in frame.pixels.chunks_exact_mut(4) {
                        pixel.copy_from_slice(&color);
                    }
                });
                if let Err(err) = result {
                    eprintln!("present failed: {err}");
                    self.signal.stop();
                }
                return;
            }
            WindowEvent::CloseRequested => self.signal.stop(),
            WindowEvent::KeyPressed(press) => match press.keysym.as_str() {
                "f" => {
                    let fullscreen = !self.window.is_fullscreen();
                    self.window.set_fullscreen(fullscreen);
                }
                "c" => {
                    self.color = (self.color + 1) % COLORS.len();
                    self.window.request_redraw();
                }
                "q" => self.signal.stop(),
                _ => {}
            },
            _ => {}
        }
        println!("{event:?}");
    }
}

fn main() -> anyhow::Result<()> {
    let options = WindowOptions {
        title: "window demo".to_owned(),
        width: 640,
        height: 480,
        fullscreen: std::env::args().any(|arg| arg == "--fullscreen"),
        ..WindowOptions::default()
    };
    let mut event_loop: EventLoop<Demo> = EventLoop::try_new()?;
    let window = Window::open(&options, &event_loop.handle())?;
    let mut demo = Demo {
        window,
        color: 0,
        signal: event_loop.get_signal(),
    };
    event_loop.run(None, &mut demo, |_| {})?;
    Ok(())
}
