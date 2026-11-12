//! Times full-frame redraws of a large photo-sized image at 3840x2160.
//!
//! Run with `cargo run --release --example render_bench`.

use std::time::{Duration, Instant};

use imvr::render::{Canvas, Texture, draw};
use imvr::types::{Background, Bitmap, ScalingMode, Upscaling};
use imvr::viewport::{Size, Viewport, ZoomAnchor};

const WIDTH: u32 = 3840;
const HEIGHT: u32 = 2160;
const RUNS: usize = 30;

struct Case {
    name: &'static str,
    setup: fn(&mut Viewport, Size),
    background: Background,
    upscaling: Upscaling,
}

fn photo(width: u32, height: u32) -> Bitmap {
    let mut seed = 0x2545_f491_u32;
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        for x in 0..width {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let noise = (seed & 0x1f) as u8;
            pixels.extend_from_slice(&[
                (x * 200 / width) as u8 + noise,
                (y * 200 / height) as u8 + noise,
                ((x + y) * 100 / (width + height)) as u8 + noise,
                255,
            ]);
        }
    }
    Bitmap::new(width, height, pixels).unwrap_or_else(|e| panic!("{e}"))
}

fn median(mut times: Vec<Duration>) -> Duration {
    times.sort();
    times[times.len() / 2]
}

fn main() {
    let bitmap = photo(6000, 4000);
    let start = Instant::now();
    let texture = Texture::new(&bitmap);
    println!("prepare 6000x4000 texture: {:?}", start.elapsed());

    let window = Size::new(WIDTH, HEIGHT);
    let stride = WIDTH as usize * 4;
    let mut buf = vec![0u8; stride * HEIGHT as usize];

    let solid = Background::Solid(Default::default());
    let cases = [
        Case {
            name: "fit (downscale 0.54)",
            setup: |v, i| v.rescale(i, ScalingMode::Full),
            background: solid,
            upscaling: Upscaling::Linear,
        },
        Case {
            name: "actual size",
            setup: |v, i| v.rescale(i, ScalingMode::None),
            background: solid,
            upscaling: Upscaling::Linear,
        },
        Case {
            name: "zoom 300% linear",
            setup: |v, i| {
                v.rescale(i, ScalingMode::None);
                v.scale_by(i, ZoomAnchor::ImageCenter, 3.0);
            },
            background: solid,
            upscaling: Upscaling::Linear,
        },
        Case {
            name: "crop, rotated 30deg, checks",
            setup: |v, i| {
                v.rescale(i, ScalingMode::Crop);
                v.rotate_to(30.0);
            },
            background: Background::Checks,
            upscaling: Upscaling::Linear,
        },
        Case {
            name: "fit, nearest neighbour",
            setup: |v, i| v.rescale(i, ScalingMode::Full),
            background: solid,
            upscaling: Upscaling::NearestNeighbour,
        },
    ];

    for case in cases {
        let mut view = Viewport::new(window);
        (case.setup)(&mut view, texture.size());
        let times = (0..RUNS)
            .map(|_| {
                let mut canvas =
                    Canvas::new(&mut buf, WIDTH, HEIGHT, stride).unwrap_or_else(|e| panic!("{e}"));
                let start = Instant::now();
                draw(
                    &mut canvas,
                    &view,
                    Some(&texture),
                    case.background,
                    case.upscaling,
                );
                start.elapsed()
            })
            .collect();
        println!(
            "{}: median {:?} over {RUNS} frames",
            case.name,
            median(times)
        );
    }
}
