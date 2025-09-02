use anyhow::{anyhow, Context, Result};
use clap::Parser;
use ffmpeg_next as ffmpeg;
use std::io::{self, Write};
use std::thread::sleep;
use std::time::{Duration, Instant};

#[derive(Parser, Debug)]
#[command(author, version, about)]
struct Args {
    input: String,
    #[arg(short, long, default_value_t = 120)]
    width: u32,
    #[arg(long, default_value = "@%#*+=-:. ")]
    charset: String,
    #[arg(short = 'a', long, default_value_t = 2.0)]
    aspect: f32,
    #[arg(short = 'b', long, default_value_t = 0.0)]
    brightness: f32,
    #[arg(short = 't', long, default_value_t = 1.0)]
    contrast: f32,
    #[arg(long)]
    max_fps: Option<f32>,
    #[arg(long)]
    no_clear: bool,
    #[arg(short = 'c', long)]
    full_color: bool,
    #[arg(short = 'i', long)]
    invert: bool,
    #[arg(short = 'p', long)]
    preview: bool,
}

fn main() -> Result<()> {
    let args = Args::parse();
    ffmpeg::init()?;

    let mut ictx = ffmpeg::format::input(&args.input)?;
    let input_stream = ictx
        .streams()
        .best(ffmpeg::media::Type::Video)
        .ok_or_else(|| anyhow!("no video stream found"))?;
    let video_index = input_stream.index();

    let ctx = ffmpeg::codec::context::Context::from_parameters(input_stream.parameters())
        .context("failed to build codec context from stream params")?;
    let mut decoder = ctx.decoder().video().context("failed to open decoder")?;

    let fps = {
        let fr = input_stream.avg_frame_rate();
        if fr.numerator() == 0 || fr.denominator() == 0 {
            30.0
        } else {
            fr.numerator() as f32 / fr.denominator() as f32
        }
    };
    let target_fps = args.max_fps.map(|m| m.min(fps)).unwrap_or(fps);
    let frame_duration = if target_fps > 0.0 {
        Duration::from_secs_f32(1.0 / target_fps)
    } else {
        Duration::from_millis(0)
    };

    let src_w = decoder.width();
    let src_h = decoder.height();
    let target_w = args.width.max(4);
    let scale = target_w as f32 / src_w as f32;
    let target_h_chars = ((src_h as f32 * scale) / args.aspect).max(2.0).round() as u32;

    
    let dst_format = if args.full_color {
        ffmpeg::format::pixel::Pixel::RGB24
    } else {
        ffmpeg::format::pixel::Pixel::GRAY8
    };

    let mut scaler = ffmpeg::software::scaling::context::Context::get(
        decoder.format(),
        src_w,
        src_h,
        dst_format,
        target_w,
        target_h_chars,
        ffmpeg::software::scaling::flag::Flags::BILINEAR,
    )?;

    if !args.no_clear {
        print!("\x1b[?25l");
        io::stdout().flush().ok();
    }

    let mut last_present = Instant::now();

    for (stream, packet) in ictx.packets() {
        if stream.index() != video_index {
            continue;
        }
        decoder.send_packet(&packet)?;
        let mut frame = ffmpeg::util::frame::video::Video::empty();
        while decoder.receive_frame(&mut frame).is_ok() {
            if args.full_color {
                render_frame_color(&mut scaler, &frame, &args)?;
            }
            else {
                render_frame_bw(&mut scaler, &frame, &args)?;
            }
            throttle(&mut last_present, frame_duration);
        }
    }

    decoder.send_eof().ok();
    let mut frame = ffmpeg::util::frame::video::Video::empty();
    while decoder.receive_frame(&mut frame).is_ok() {
        if args.full_color {
                render_frame_color(&mut scaler, &frame, &args)?;
            }
        else {
                render_frame_bw(&mut scaler, &frame, &args)?;
            }
            throttle(&mut last_present, frame_duration);
    }



    if !args.no_clear {
        print!("\x1b[0m\x1b[?25h");
        io::stdout().flush().ok();
    }

    Ok(())
}

fn throttle(last_present: &mut Instant, frame_duration: Duration) {
    if frame_duration.is_zero() {
        return;
    }
    let now = Instant::now();
    let elapsed = now.duration_since(*last_present);
    if elapsed < frame_duration {
        sleep(frame_duration - elapsed);
    }
    *last_present = Instant::now();
}

fn render_frame_color(
    scaler: &mut ffmpeg::software::scaling::context::Context,
    src: &ffmpeg::util::frame::video::Video,
    args: &Args,
) -> Result<()> {
    let mut rgb = ffmpeg::util::frame::video::Video::empty();
    scaler.run(src, &mut rgb)?;

    let w = rgb.width() as usize;
    let h = rgb.height() as usize;
    let stride = rgb.stride(0) as usize;
    let data = rgb.data(0);

    let charset = &args.charset;
    let chars: Vec<char> = charset.chars().collect();
    let n = chars.len().max(2);

    if !args.no_clear {
        print!("\x1b[2J\x1b[H");
    }

    let mut out = String::with_capacity(((w * 20 + 1) * h) + 10);
    for y in 0..h {
        let row_start = y * stride;
        let row = &data[row_start..row_start + w * 3];
        for x in 0..w {
            let r = row[x * 3];
            let g = row[x * 3 + 1];
            let b = row[x * 3 + 2];

            let lum = (0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32) / 255.0;
            let idx = (lum * (n as f32 - 1.0)).round() as usize;
            let ch = chars[idx.min(n - 1)];

            // ANSI 24-bit foreground color
            out.push_str(&format!("\x1b[38;2;{};{};{}m{}", r, g, b, ch));
        }
        out.push('\n');
    }

    out.push_str("\x1b[0m"); // reset colors

    if args.preview {
        print!("{out}");
        io::stdout().flush().ok();
    }
    Ok(())
}

fn render_frame_bw(
    scaler: &mut ffmpeg::software::scaling::context::Context,
    src: &ffmpeg::util::frame::video::Video,
    args: &Args,
) -> Result<()> {
    // Scale+convert to GRAY8 at target size
    let mut gray = ffmpeg::util::frame::video::Video::empty();
    scaler.run(src, &mut gray).context("scaling failed")?;

    let w = gray.width() as usize;
    let h = gray.height() as usize;
    let stride = gray.stride(0) as usize;
    let data = gray.data(0);

    let mut charset = &args.charset;
    let reversed = charset.chars().rev().collect();
    if args.invert {
        charset = &reversed;
    }
    let lut = build_lut(charset);

    if !args.no_clear {
        // Clear screen and home cursor
        print!("\x1b[2J\x1b[H");
    }

    // Build one big String to minimize stdout writes
    let mut out = String::with_capacity((w + 1) * h);
    for y in 0..h {
        let row_start = y * stride;
        let row = &data[row_start..row_start + w];
        for &px in row {
            // px is 0..=255, map to char
            let adjusted = (args.contrast * (px as f32) + args.brightness)
                .clamp(0.0, 255.0) as u8;
            let ch = lut[adjusted as usize];
            out.push(ch);
        }
        out.push('\n');
    }

    if args.preview {
        print!("{out}");
        io::stdout().flush().ok();
    }

    Ok(())
}

fn build_lut(charset: &str) -> Vec<char> {
    // Map 0..=255 -> characters, darkest->lightest ordering
    let chars: Vec<char> = charset.chars().collect();
    let n = chars.len().max(2);
    let mut lut = Vec::with_capacity(256);
    for i in 0..256 {
        // invert so 0 (black) -> darkest char (index 0)
        let t = i as f32 / 255.0;
        let idx = (t * (n as f32 - 1.0)).round() as usize;
        lut.push(chars[idx.min(n - 1)]);
    }
    lut
}