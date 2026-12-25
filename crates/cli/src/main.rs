//! Command line front end, mostly for testing the engine without the app.

use std::{
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

use anyhow::{ensure, Context, Result};
use clap::{Args, Parser, Subcommand};
use studio_core::{project::Project, recording::Recording, Timeline};
use studio_media::{export, ExportOptions, Format, Source};
use studio_render::{Gpu, Renderer};

#[derive(Parser)]
#[command(about = "Turn raw screen recordings into polished videos")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Write a project.json with the automatic zooms, ready to edit by hand
    Plan { recording: PathBuf },
    /// Export the finished video (.mp4 or .gif)
    Render {
        #[command(flatten)]
        input: Input,
        #[arg(short, long, default_value = "out.mp4")]
        output: PathBuf,
        #[arg(long, default_value_t = 60.0)]
        fps: f64,
        /// Seconds in the finished video; exports only part of it
        #[arg(long, default_value_t = 0.0)]
        from: f64,
        #[arg(long, default_value_t = f64::MAX)]
        to: f64,
        /// x264 quality, lower is better
        #[arg(long, default_value_t = 16)]
        crf: u32,
    },
    /// Save a single finished frame as a PNG
    Frame {
        #[command(flatten)]
        input: Input,
        /// Seconds in the original recording
        #[arg(short, long)]
        time: f64,
        #[arg(short, long, default_value = "frame.png")]
        output: PathBuf,
    },
}

#[derive(Args)]
struct Input {
    recording: PathBuf,
    /// Defaults to project.json inside the recording, if there is one
    #[arg(long)]
    project: Option<PathBuf>,
    /// Length of the video's shorter side
    #[arg(long, default_value_t = 1080)]
    size: u32,
}

impl Input {
    fn load(&self) -> Result<(Recording, Project)> {
        let rec = Recording::load(&self.recording)?;
        let default = self.recording.join("project.json");
        let path = self
            .project
            .clone()
            .or_else(|| default.exists().then_some(default));
        let project = match path {
            Some(p) => serde_json::from_str(
                &fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?,
            )
            .with_context(|| format!("parsing {}", p.display()))?,
            None => Project::default(),
        };
        Ok((rec, project))
    }
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Cmd::Plan { recording } => plan(&recording),
        Cmd::Render {
            input,
            output,
            fps,
            from,
            to,
            crf,
        } => {
            let (rec, project) = input.load()?;
            let gif = output
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("gif"));
            let opts = ExportOptions {
                output,
                format: if gif { Format::Gif } else { Format::Mp4 },
                size: project
                    .aspect
                    .size(input.size, (rec.meta.width, rec.meta.height)),
                fps,
                crf,
                range: Some((from, to)),
            };
            let gpu = Gpu::open()?;
            eprintln!("{}x{} on {}", opts.size.0, opts.size.1, gpu.name());
            let started = Instant::now();
            let mut last = 0;
            export(&gpu, &input.recording, &rec, &project, &opts, |p| {
                let percent = (p * 100.0) as u32;
                if percent >= last + 10 {
                    last = percent;
                    eprint!("{percent}% ");
                }
                true
            })?;
            eprintln!(
                "\n{} in {:.1}s",
                opts.output.display(),
                started.elapsed().as_secs_f64()
            );
            Ok(())
        }
        Cmd::Frame {
            input,
            time,
            output,
        } => frame(&input, time, &output),
    }
}

fn plan(dir: &Path) -> Result<()> {
    let rec = Recording::load(dir)?;
    let path = dir.join("project.json");
    ensure!(
        !path.exists(),
        "{} already exists; move it away first",
        path.display()
    );
    let mut project = Project::default();
    project.zooms = Some(Timeline::new(&rec, &project, 1920, 1080).zooms);
    fs::write(&path, serde_json::to_string_pretty(&project)? + "\n")?;
    println!("Wrote {}", path.display());
    Ok(())
}

fn frame(input: &Input, time: f64, output: &Path) -> Result<()> {
    let (rec, project) = input.load()?;
    ensure!(
        (0.0..=rec.meta.duration).contains(&time),
        "time is outside the recording"
    );
    let video = (rec.meta.width, rec.meta.height);
    let size = project.aspect.size(input.size, video);
    let timeline = Timeline::new(&rec, &project, size.0, size.1);
    let renderer = Renderer::new(&Gpu::open()?, size, video, &rec.meta, &project)?;
    let mut source = Source::open(&input.recording, &rec.meta, time, video, rec.meta.fps)?;
    renderer.set_screen(source.frame_at(time)?.context("the video has no frames")?);
    let mut rgba = Vec::new();
    renderer.render(&timeline, time, 60.0, &mut rgba)?;

    let file =
        fs::File::create(output).with_context(|| format!("creating {}", output.display()))?;
    let mut png = png::Encoder::new(std::io::BufWriter::new(file), size.0, size.1);
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    png.write_header()?.write_image_data(&rgba)?;
    Ok(())
}
