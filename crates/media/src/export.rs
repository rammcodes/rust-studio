use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::mpsc::sync_channel,
    thread,
};

use anyhow::{bail, ensure, Context, Result};
use studio_core::{
    edit::{length, Edit},
    project::Project,
    recording::{AudioKind, Recording},
    Timeline,
};
use studio_render::{Gpu, Renderer};

use crate::Source;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Mp4,
    Gif,
}

#[derive(Debug, Clone)]
pub struct ExportOptions {
    pub output: PathBuf,
    pub format: Format,
    pub size: (u32, u32),
    pub fps: f64,
    /// x264 quality; lower is better.
    pub crf: u32,
    /// Part of the finished video to export, in seconds.
    pub range: Option<(f64, f64)>,
}

/// Renders the finished video. `progress` gets a 0..1 fraction and returns
/// false to cancel, in which case the half-written file is removed and the
/// result is `Ok(false)`.
pub fn export(
    gpu: &Gpu,
    dir: &Path,
    rec: &Recording,
    project: &Project,
    opts: &ExportOptions,
    mut progress: impl FnMut(f64) -> bool,
) -> Result<bool> {
    ensure!(
        (1.0..=240.0).contains(&opts.fps),
        "frame rate must be between 1 and 240"
    );
    let edit = Edit::new(&project.clips, rec.meta.duration);
    let (from, to) = opts.range.unwrap_or((0.0, edit.duration()));
    let to = to.min(edit.duration());
    ensure!(
        from >= 0.0 && from < to,
        "nothing to export between {from}s and {to}s"
    );

    let timeline = Timeline::new(rec, project, opts.size.0, opts.size.1);
    let video = (rec.meta.width, rec.meta.height);
    let renderer = Renderer::new(gpu, opts.size, video, &rec.meta, project)?;
    let total = ((to - from) * opts.fps).round().max(1.0) as u64;

    let mut encoder = encoder(dir, rec, project, &edit, opts, (from, to))?;
    let mut pipe = encoder.stdin.take().expect("stdin is piped");
    let mut log = encoder.stderr.take().expect("stderr is piped");
    let log = thread::spawn(move || {
        let mut text = String::new();
        let _ = log.read_to_string(&mut text);
        text
    });
    // Encode on another thread so the GPU is not left waiting.
    let (tx, rx) = sync_channel::<Vec<u8>>(3);
    let writer = thread::spawn(move || rx.iter().try_for_each(|f| pipe.write_all(&f)));

    let mut source: Option<(usize, Source)> = None;
    let mut drew = Ok(true);
    for i in 0..total {
        let (clip, t) = edit.to_source(from + i as f64 / opts.fps);
        let mut step = || -> Result<Vec<u8>> {
            if source.as_ref().is_none_or(|s| s.0 != clip) {
                source = Some((clip, Source::open(dir, &rec.meta, t, video, rec.meta.fps)?));
            }
            let source = &mut source.as_mut().expect("just opened").1;
            if let Some(pixels) = source.frame_at(t)? {
                renderer.set_screen(pixels);
            }
            let mut out = Vec::with_capacity(opts.size.0 as usize * opts.size.1 as usize * 4);
            renderer.render(&timeline, t, opts.fps, &mut out)?;
            Ok(out)
        };
        match step() {
            Ok(frame) => {
                if tx.send(frame).is_err() {
                    break; // The encoder died; its log explains why.
                }
            }
            Err(e) => {
                drew = Err(e);
                break;
            }
        }
        if !progress((i + 1) as f64 / total as f64) {
            drew = Ok(false);
            break;
        }
    }
    drop(tx);
    if !matches!(drew, Ok(true)) {
        let _ = encoder.kill();
    }
    let _ = writer.join();
    let status = encoder.wait()?;
    let log = log.join().unwrap_or_default();
    match drew {
        Ok(true) if status.success() => Ok(true),
        Ok(true) => bail!("could not write {}:\n{}", opts.output.display(), log.trim()),
        other => {
            let _ = std::fs::remove_file(&opts.output);
            other
        }
    }
}

fn encoder(
    dir: &Path,
    rec: &Recording,
    project: &Project,
    edit: &Edit,
    opts: &ExportOptions,
    range: (f64, f64),
) -> Result<Child> {
    let mut cmd = crate::ffmpeg();
    cmd.args([
        "-loglevel",
        "error",
        "-y",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgba",
    ])
    .args(["-s", &format!("{}x{}", opts.size.0, opts.size.1)])
    .args(["-r", &opts.fps.to_string(), "-i", "-"]);
    let mut graph = String::new();
    match opts.format {
        Format::Gif => {
            graph += "[0:v]split[a][b];[a]palettegen=stats_mode=diff[p];\
                      [b][p]paletteuse=dither=bayer:bayer_scale=4[v]";
            cmd.args(["-filter_complex", &graph, "-map", "[v]", "-loop", "0"]);
        }
        Format::Mp4 => {
            graph += "[0:v]scale=out_color_matrix=bt709:out_range=tv:flags=accurate_rnd,\
                      format=yuv420p[v]";
            let mut mixed = 0;
            for track in &rec.meta.audio {
                let volume = match track.kind {
                    AudioKind::Microphone => project.audio.microphone,
                    AudioKind::System => project.audio.system,
                };
                let file = dir.join(&track.file);
                if volume <= 0.0 || !file.is_file() {
                    continue;
                }
                cmd.args(["-format_whitelist", "wav", "-i"]).arg(file);
                mixed += 1;
                graph += &audio_graph(mixed, track.offset, volume, edit);
            }
            if mixed > 0 {
                for i in 1..=mixed {
                    graph += if i == 1 { ";[t1]" } else { "" };
                    if i > 1 {
                        graph += &format!("[t{i}]");
                    }
                }
                graph += &format!(
                    "amix=inputs={mixed}:normalize=0,alimiter=limit=0.95:level=0,\
                     atrim={}:{},asetpts=PTS-STARTPTS[a]",
                    range.0, range.1
                );
            }
            cmd.args(["-filter_complex", &graph, "-map", "[v]"]);
            if mixed > 0 {
                cmd.args(["-map", "[a]", "-c:a", "aac", "-b:a", "192k", "-ar", "48000"]);
            }
            // Say exactly which colours these are, or players guess wrong.
            cmd.args(["-colorspace", "bt709", "-color_primaries", "bt709"])
                .args(["-color_trc", "iec61966-2-1", "-color_range", "tv"])
                .args([
                    "-c:v",
                    "libx264",
                    "-preset",
                    "veryfast",
                    "-crf",
                    &opts.crf.to_string(),
                ])
                .args(["-movflags", "+faststart"]);
        }
    }
    cmd.arg(&opts.output)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("could not start ffmpeg. Is ffmpeg.exe in the same folder as the app?")
}

/// Lines an audio file up with the video, then applies the same cuts and
/// speed changes to it. Speeding up keeps the pitch.
fn audio_graph(input: usize, offset: f64, volume: f64, edit: &Edit) -> String {
    let n = edit.clips.len();
    let mut g = format!(";[{input}:a]aresample=48000,aformat=channel_layouts=stereo,");
    if offset < 0.0 {
        g += &format!("atrim=start={:.6},asetpts=PTS-STARTPTS,", -offset);
    } else {
        g += &format!("adelay={:.3}:all=1,", offset * 1000.0);
    }
    g += &format!("volume={volume:.3},asplit={n}");
    for i in 0..n {
        g += &format!("[s{input}_{i}]");
    }
    for (i, c) in edit.clips.iter().enumerate() {
        g += &format!(
            ";[s{input}_{i}]atrim={:.6}:{:.6},asetpts=PTS-STARTPTS,{}\
             apad=whole_dur={len:.6},atrim=0:{len:.6}[c{input}_{i}]",
            c.start,
            c.end,
            tempo(c.speed),
            len = length(c),
        );
    }
    g += ";";
    for i in 0..n {
        g += &format!("[c{input}_{i}]");
    }
    g + &format!("concat=n={n}:v=0:a=1[t{input}]")
}

/// One `atempo` step is limited to 0.5..2 for best quality, so chain them.
fn tempo(mut speed: f64) -> String {
    let mut out = String::new();
    while speed > 2.0 {
        out += "atempo=2,";
        speed /= 2.0;
    }
    while speed < 0.5 {
        out += "atempo=0.5,";
        speed *= 2.0;
    }
    if (speed - 1.0).abs() > 1e-6 {
        out += &format!("atempo={speed:.6},");
    }
    out
}
