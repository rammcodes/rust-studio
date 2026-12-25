//! Records the screen, the mouse and sound into a recording folder.

#[cfg(windows)]
#[path = "windows.rs"]
mod platform;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{bail, ensure, Context, Result};
use studio_core::recording::{AudioKind, CursorShape, Event, Meta, TimedEvent};

use crate::sound::{self, Input, Microphone};

pub use platform::{exclude_from_capture, targets, STOP_SHORTCUT};

const FPS: u32 = 60;
/// How often the mouse is read.
const POLL: Duration = Duration::from_millis(8);
/// The end of a recording is the user going for the Stop button. Clicks in
/// this window are dropped so they do not cause a zoom.
const STOP_CLICK: f64 = 0.7;

/// A rectangle in desktop pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// Something that can be recorded: a whole display or one window.
#[derive(Debug, Clone)]
pub struct Target {
    pub label: String,
    pub is_window: bool,
    pub area: Area,
    /// Display the area is on.
    screen: Screen,
    #[cfg_attr(not(windows), allow(dead_code))]
    window: isize,
}

#[derive(Debug, Clone, Default)]
#[cfg_attr(not(windows), allow(dead_code))]
struct Screen {
    area: Area,
    scale: f64,
    handle: isize,
    /// Position in the graphics system's list, for the fallback capture method.
    adapter: u32,
    output: u32,
    vendor: u32,
}

/// One way to capture: a full set of ffmpeg arguments and what it will show.
struct Method {
    name: &'static str,
    args: Vec<String>,
    area: Area,
    /// Records the window itself, wherever it goes, rather than the part of
    /// the screen it is on.
    follows_window: bool,
}

struct Mouse {
    x: i32,
    y: i32,
    held: bool,
    /// Pressed at any point since the last look, even if already released.
    tapped: bool,
    /// Some key was pressed. We never learn which.
    typed: bool,
    shape: CursorShape,
}

#[derive(Debug, Clone)]
pub struct Options {
    pub target: Target,
    pub microphone: Microphone,
    pub system_sound: bool,
    pub folder: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Status {
    Starting,
    Recording(Instant),
}

pub struct Recorder {
    stop: Arc<AtomicBool>,
    status: Arc<Mutex<Status>>,
    worker: Option<JoinHandle<Result<Finished>>>,
}

pub struct Finished {
    pub folder: PathBuf,
    /// Things that went wrong without spoiling the recording.
    pub warnings: Vec<String>,
}

impl Recorder {
    pub fn start(options: Options) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new(Status::Starting));
        let (s, st) = (stop.clone(), status.clone());
        let worker = thread::spawn(move || record(&options, &s, &st));
        Self {
            stop,
            status,
            worker: Some(worker),
        }
    }

    pub fn status(&self) -> Status {
        *self.status.lock().unwrap()
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// The result, once the recording has been saved or has failed.
    pub fn finished(&mut self) -> Option<Result<Finished>> {
        if !self.worker.as_ref()?.is_finished() {
            return None;
        }
        let result = self.worker.take()?.join();
        Some(result.unwrap_or_else(|_| Err(anyhow::anyhow!("the recorder crashed"))))
    }
}

fn record(o: &Options, stop: &AtomicBool, status: &Mutex<Status>) -> Result<Finished> {
    fs::create_dir_all(&o.folder)
        .with_context(|| format!("could not create {}", o.folder.display()))?;
    let mut keep = false;
    let result = record_into(o, stop, status, &mut keep);
    if keep {
        return result.with_context(|| {
            format!(
                "something was recorded and is kept in {}",
                o.folder.display()
            )
        });
    }
    if result.is_err() {
        // Leave nothing half-made in the user's list. Only our own files.
        for name in ["screen.mkv", "microphone.wav", "system.wav"] {
            let _ = fs::remove_file(o.folder.join(name));
        }
        let _ = fs::remove_dir(&o.folder);
    }
    result
}

/// Sets `keep` once there is something worth keeping, whatever happens next.
fn record_into(
    o: &Options,
    stop: &AtomicBool,
    status: &Mutex<Status>,
    keep: &mut bool,
) -> Result<Finished> {
    let mut warnings = Vec::new();
    let target = platform::prepare(&o.target)?;
    let area = target.area;
    ensure!(
        area.w >= 16 && area.h >= 16,
        "that window is too small to record"
    );

    // Sound first, so it is already running when the video starts.
    let mut sounds = Vec::new();
    let mut open =
        |kind, file: &str, input| match sound::Capture::start(input, &o.folder.join(file)) {
            Ok(c) => sounds.push((kind, file.to_string(), c)),
            Err(e) => warnings.push(match kind {
                AudioKind::Microphone => format!("The microphone was not recorded: {e:#}"),
                AudioKind::System => format!("System sound was not recorded: {e:#}"),
            }),
        };
    if o.microphone != Microphone::Off {
        let input = Input::Microphone(o.microphone.clone());
        open(AudioKind::Microphone, "microphone.wav", input);
    }
    if o.system_sound {
        open(AudioKind::System, "system.wav", Input::System);
    }

    let video = o.folder.join("screen.mkv");
    let mut capture = VideoCapture::start(&target, &video)?;
    let mut area = capture.area;
    if target.is_window && !capture.follows_window {
        warnings.push(
            "This computer could not record the window on its own, so the part of the screen \
             it was on was recorded. Check that nothing else showed up in front of it."
                .into(),
        );
    }
    let zero = capture.first_frame;
    let since = |t: SystemTime| match t.duration_since(zero) {
        Ok(d) => d.as_secs_f64(),
        Err(e) => -e.duration().as_secs_f64(),
    };
    let begun = Instant::now().checked_sub(zero.elapsed().unwrap_or_default());
    *status.lock().unwrap() = Status::Recording(begun.unwrap_or_else(Instant::now));

    let mut mouse = platform::MouseReader::new()?;
    let mut events: Vec<TimedEvent> = Vec::new();
    let (mut at, mut held, mut shape) = (None, false, CursorShape::Arrow);
    let mut died = false;
    *keep = true;
    // The shortcut is watched here so it works whatever the window is doing.
    while !stop.load(Ordering::Relaxed) && !platform::stop_shortcut_pressed() {
        if let Some(status) = capture.child.try_wait()? {
            warnings.push(format!(
                "Recording ended early because the capture stopped ({status})."
            ));
            died = true;
            break;
        }
        if capture.follows_window {
            if let Some((x, y)) = platform::window_corner(&target) {
                (area.x, area.y) = (x, y);
            }
        }
        let m = mouse.read();
        let t = since(SystemTime::now());
        let (x, y) = ((m.x - area.x) as f64, (m.y - area.y) as f64);
        let mut log = |event| events.push(TimedEvent { t, event });
        if at != Some((x, y)) {
            at = Some((x, y));
            log(Event::Move { x, y });
        }
        if m.shape != shape {
            shape = m.shape;
            log(Event::Cursor { shape });
        }
        let inside = x >= 0.0 && y >= 0.0 && x < area.w as f64 && y < area.h as f64;
        if m.typed {
            log(Event::Key);
        }
        let pressed = m.held || (m.tapped && !held);
        if pressed && !held && inside {
            held = true;
            log(Event::Down { x, y });
        }
        if held && !m.held {
            held = false;
            log(Event::Up { x, y });
        }
        thread::sleep(POLL);
    }
    let duration = since(SystemTime::now());
    let saved = if died { Ok(()) } else { capture.finish() };
    let audio = sounds
        .into_iter()
        .filter_map(|(kind, file, c)| match c.finish() {
            Ok(started) => Some(studio_core::recording::AudioTrack {
                kind,
                file,
                offset: since(started),
            }),
            Err(e) => {
                warnings.push(format!("Some sound could not be saved: {e:#}"));
                None
            }
        })
        .collect();
    if duration <= 0.3 {
        *keep = false;
        bail!("the recording was too short");
    }
    if let Err(e) = saved {
        // Nearly all of the video is normally fine, so never throw it away.
        warnings.push(format!("The end of the recording may be missing: {e:#}"));
    }

    events.retain(|e| {
        !(matches!(e.event, Event::Down { .. } | Event::Up { .. }) && e.t > duration - STOP_CLICK)
    });
    let meta = Meta {
        width: area.w as u32,
        height: area.h as u32,
        fps: FPS as f64,
        duration,
        ui_scale: target.screen.scale,
        video: "screen.mkv".into(),
        audio,
    };
    save(&o.folder, &meta, &events)?;
    Ok(Finished {
        folder: o.folder.clone(),
        warnings,
    })
}

fn save(folder: &Path, meta: &Meta, events: &[TimedEvent]) -> Result<()> {
    let mut lines = String::new();
    for e in events {
        lines += &serde_json::to_string(e)?;
        lines.push('\n');
    }
    fs::write(folder.join("events.jsonl"), lines).context("saving the mouse movement")?;
    // Last, because a folder with meta.json counts as a complete recording.
    fs::write(
        folder.join("meta.json"),
        serde_json::to_string_pretty(meta)?,
    )
    .context("saving the recording")
}

struct VideoCapture {
    child: Child,
    first_frame: SystemTime,
    log: Arc<Mutex<String>>,
    area: Area,
    follows_window: bool,
}

impl VideoCapture {
    /// Tries each capture method until one produces a frame.
    fn start(target: &Target, output: &Path) -> Result<Self> {
        let mut problems = String::new();
        for method in platform::methods(target, FPS) {
            match Self::attempt(&method, output) {
                Ok(c) => return Ok(c),
                Err(e) => problems += &format!("\n- {}: {e:#}", method.name),
            }
        }
        bail!("the screen could not be captured. Methods tried:{problems}")
    }

    fn attempt(method: &Method, output: &Path) -> Result<Self> {
        let mut child = studio_media::ffmpeg()
            .args(["-loglevel", "info", "-nostats", "-y"])
            .args(&method.args)
            // Frequent keyframes keep scrubbing in the editor quick.
            .args(["-g", "30", "-bf", "0"])
            .arg(output)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("could not start ffmpeg. Is ffmpeg.exe in the same folder as the app?")?;
        platform::tie_to_app(&child);
        let stderr = child.stderr.take().expect("stderr is piped");
        let log = Arc::new(Mutex::new(String::new()));
        let (tx, rx) = mpsc::channel();
        let shared = log.clone();
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                // The filter from `stamp` prints the clock at the first frame.
                if let Some(t) = line.rsplit(' ').next().and_then(|w| w.parse::<f64>().ok()) {
                    if t > 1.6e9 {
                        let _ = tx.send(UNIX_EPOCH + Duration::from_secs_f64(t));
                        continue;
                    }
                }
                let mut log = shared.lock().unwrap();
                if log.len() < 20_000 {
                    *log += &line;
                    log.push('\n');
                }
            }
        });
        match rx.recv_timeout(Duration::from_secs(8)) {
            Ok(first_frame) => {
                // Encoders can still refuse the first frame, so look again.
                thread::sleep(Duration::from_millis(250));
                if child.try_wait()?.is_none() {
                    return Ok(Self {
                        child,
                        first_frame,
                        log,
                        area: method.area,
                        follows_window: method.follows_window,
                    });
                }
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        let log = log.lock().unwrap();
        bail!("{}", tail(&log, 3))
    }

    /// Asks ffmpeg to finish the file properly.
    fn finish(&mut self) -> Result<()> {
        if let Some(mut stdin) = self.child.stdin.take() {
            let _ = stdin.write_all(b"q");
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if let Some(status) = self.child.try_wait()? {
                ensure!(status.success(), "{}", tail(&self.log.lock().unwrap(), 1));
                return Ok(());
            }
            thread::sleep(Duration::from_millis(20));
        }
        // The file format survives this, minus the last moment.
        let _ = self.child.kill();
        let _ = self.child.wait();
        Ok(())
    }
}

impl Drop for VideoCapture {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The last few lines, which is where ffmpeg says what went wrong.
fn tail(log: &str, lines: usize) -> String {
    let lines = log
        .lines()
        .rev()
        .filter(|l| !l.trim().is_empty())
        .take(lines);
    lines
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join(" / ")
}

/// Filters that start time at zero, print the wall clock when the first frame
/// arrives (so the mouse log can be lined up) and hold a steady frame rate.
fn stamp(fps: u32) -> String {
    format!("setpts='if(eq(N,0),0*print(time(0),32),PTS-STARTPTS)',fps={fps}")
}
