//! `frameforge-pro bench-1080p [frames]` — the 1080p editing, playback and
//! export benchmark (Task 3).
//!
//! Everything runs through the application's own paths on a 1920×1080, 24 fps
//! sequence, with no window:
//!
//! 1. **Source.** A Bars and Tone sequence is exported to a real 1080p H.264 +
//!    AAC file, which is then imported with `file.import` and placed on V1/A1.
//!    Playback and export below therefore decode real H.264, not a generator.
//! 2. **Editing.** `timeline.razor` cuts V1 at `frames` points through
//!    `App::execute` (the undo journal, the dirty flag and the monitor cache
//!    included), then every cut is undone; each is timed.
//! 3. **Playback.** `render_sequence` renders `frames` consecutive frames at
//!    full and at half resolution, in order, as the program monitor asks for
//!    them, with the audio mix for each frame.
//! 4. **Export.** The queue's own `engine_settings` exports `frames` frames as
//!    H.264 and as ProRes.
//!
//! It prints measured numbers and nothing else: no estimate, no projection.
//! Interactive UI latency (painting, input) is not measured here.

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;

use filmcraft_export::{Format, Progress};
use filmcraft_render::RenderOptions;
use filmcraft_time::{FrameRate, Tick, TimeRange};
use serde_json::json;

use crate::app::App;
use crate::export::{QueuedExport, engine_settings};

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;
const RATE: FrameRate = FrameRate::FPS_24;

pub fn run(args: &[String]) -> ExitCode {
    let frames = args.first().and_then(|value| value.parse::<i64>().ok()).unwrap_or(48).clamp(2, 600);
    match measure(frames) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("bench-1080p failed: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Milliseconds as a summary: mean, 95th percentile and worst.
fn summary(mut samples: Vec<f64>) -> String {
    if samples.is_empty() {
        return "no samples".to_string();
    }
    samples.sort_by(f64::total_cmp);
    let mean = samples.iter().sum::<f64>() / samples.len() as f64;
    let p95 = samples.get(((samples.len() as f64 * 0.95).ceil() as usize).saturating_sub(1)).copied().unwrap_or(mean);
    let worst = samples.last().copied().unwrap_or(mean);
    format!("mean {mean:.2} ms, p95 {p95:.2} ms, worst {worst:.2} ms")
}

fn sequence_app(name: &str) -> Result<App, String> {
    let mut app = App::new();
    app.execute("file.newSequence", json!({"name": name, "width": WIDTH, "height": HEIGHT, "fps": 24, "video": 1, "audio": 1}))?;
    Ok(app)
}

fn export_with(app: &App, format: Format, path: &std::path::Path, frames: i64) -> Result<(f64, u64), String> {
    let seq = app.sequence_id().ok_or("no sequence")?;
    let job = QueuedExport {
        label: format!("{format:?}"),
        path: path.display().to_string(),
        format,
        range: Some(TimeRange::new(Tick::ZERO, RATE.tick_of(frames))),
        include_audio: true,
        bitrate_kbps: 20_000,
    };
    let doc = app.document();
    let sources = frameforge_bridge::ProjectSources::build(&doc).map_err(|error| error.to_string())?;
    let started = Instant::now();
    let report = filmcraft_export::export(&Arc::new(doc.project.clone()), seq, &engine_settings(&job), &sources, &Progress::default())
        .map_err(|error| format!("{format:?} export: {error}"))?;
    Ok((started.elapsed().as_secs_f64(), report.bytes))
}

fn measure(frames: i64) -> Result<(), String> {
    let dir = std::env::temp_dir().join(format!("frameforge-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let seconds = (frames as f64 / 24.0).ceil().max(1.0) + 1.0;

    println!("FrameForge Pro bench-1080p (a local measurement unless this line is in a CI log)");
    println!(
        "machine: {} logical processors; {} {}",
        std::thread::available_parallelism().map_or(0, usize::from),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    println!("sequence: {WIDTH}x{HEIGHT} @ 24 fps, {frames} frames per measurement");

    // 1. A real H.264 source.
    let mut generator = sequence_app("Source")?;
    let item = generator.execute("file.newBarsAndTone", json!({"seconds": seconds}))?["item"].as_u64().ok_or("no generator item")?;
    generator.execute("timeline.place", json!({"item": item, "track": "V1", "audioTrack": "A1", "seconds": 0.0}))?;
    let source = dir.join("source-1080p.mp4");
    let (made, bytes) = export_with(&generator, Format::H264, &source, (seconds as i64) * 24)?;
    println!("source: {:.0} s of Bars and Tone encoded to H.264 + AAC in {made:.2} s ({:.1} MB)", seconds, bytes as f64 / 1e6);

    let mut app = sequence_app("Bench")?;
    let imported = app.execute("file.import", json!({"paths": [source.display().to_string()]}))?;
    let media = imported["items"].get(0).and_then(serde_json::Value::as_u64).ok_or_else(|| format!("the H.264 source did not import: {imported}"))?;
    app.execute("timeline.place", json!({"item": media, "track": "V1", "audioTrack": "A1", "seconds": 0.0}))?;
    let seq = app.sequence_id().ok_or("no sequence")?;

    // 2. Editing: razor cuts and their undos through the app's own path.
    let mut cuts = Vec::new();
    for index in 1..=frames {
        let time = RATE.tick_of(index);
        let started = Instant::now();
        app.execute("timeline.razor", json!({"time": time.0, "track": "V1"}))?;
        cuts.push(started.elapsed().as_secs_f64() * 1e3);
    }
    let mut undos = Vec::new();
    for _ in 0..frames {
        let started = Instant::now();
        app.undo();
        undos.push(started.elapsed().as_secs_f64() * 1e3);
    }
    println!("edit: {} razor cuts, {}", cuts.len(), summary(cuts));
    println!("edit: {} undos, {}", undos.len(), summary(undos));

    // 3. Playback: consecutive frames as the monitor asks for them.
    let rate = app.sequence().map(|sequence| sequence.settings.sample_rate).unwrap_or(48_000);
    let samples_per_frame = rate as usize / 24;
    for (label, scale) in [("full", 1.0), ("half", 0.5)] {
        let mut render = Vec::new();
        let mut mix = Vec::new();
        let started = Instant::now();
        for frame in 0..frames {
            let t = RATE.tick_of(frame);
            let begun = Instant::now();
            app.with_sources(|project, sources| filmcraft_render::render_sequence(project, seq, t, RenderOptions { scale, ..Default::default() }, sources))
                .ok_or_else(|| format!("render frame {frame}: no sources"))?;
            render.push(begun.elapsed().as_secs_f64() * 1e3);
            let sequence = app.sequence().ok_or("no sequence")?.clone();
            let begun = Instant::now();
            app.with_sources(|project, sources| {
                filmcraft_render::audio::mix_sequence(project, &sequence, frame * samples_per_frame as i64, samples_per_frame, sources)
            })
            .ok_or_else(|| format!("mix frame {frame}: no sources"))?;
            mix.push(begun.elapsed().as_secs_f64() * 1e3);
        }
        let wall = started.elapsed().as_secs_f64();
        println!(
            "playback {label} ({scale}): {:.2} frames/s over {frames} frames; render {}; audio mix {}",
            frames as f64 / wall,
            summary(render),
            summary(mix)
        );
    }

    // 4. Export through the queue's settings.
    for (format, extension) in [(Format::H264, "mp4"), (Format::ProRes, "mov")] {
        let (wall, bytes) = export_with(&app, format, &dir.join(format!("export.{extension}")), frames)?;
        println!("export {format:?}: {frames} frames in {wall:.2} s ({:.2} frames/s, {:.1} MB)", frames as f64 / wall, bytes as f64 / 1e6);
    }

    let _ = std::fs::remove_dir_all(&dir);
    println!("not measured: UI painting and input latency, real camera footage (the source is generated bars re-encoded as H.264), GPU paths");
    Ok(())
}
