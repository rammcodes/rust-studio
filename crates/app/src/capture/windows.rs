use std::{
    ffi::c_void, mem::size_of, os::windows::io::AsRawHandle, process::Child, thread, time::Duration,
};

use anyhow::{Context, Result};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use studio_core::recording::CursorShape;
use windows::{
    core::BOOL,
    Win32::{
        Foundation::{HANDLE, HWND, LPARAM, POINT, RECT},
        Graphics::{
            Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS},
            Dxgi::{CreateDXGIFactory1, IDXGIFactory1},
            Gdi::{
                EnumDisplayMonitors, GetMonitorInfoW, MonitorFromWindow, HDC, HMONITOR,
                MONITORINFO, MONITOR_DEFAULTTONEAREST,
            },
        },
        System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            Input::KeyboardAndMouse::{GetAsyncKeyState, GetLastInputInfo, LASTINPUTINFO},
            WindowsAndMessaging::{
                EnumWindows, GetCursorInfo, GetSystemMetrics, GetWindowLongW, GetWindowTextW,
                GetWindowThreadProcessId, IsIconic, IsWindowVisible, LoadCursorW,
                SetForegroundWindow, SetWindowDisplayAffinity, ShowWindow, CURSORINFO, GWL_EXSTYLE,
                HCURSOR, IDC_HAND, IDC_IBEAM, SM_SWAPBUTTON, SW_RESTORE, WDA_EXCLUDEFROMCAPTURE,
                WDA_NONE, WS_EX_TOOLWINDOW,
            },
        },
    },
};

use super::{stamp, Area, Method, Mouse, Screen, Target};

const NVIDIA: u32 = 0x10de;
const AMD: u32 = 0x1002;

impl From<RECT> for Area {
    fn from(r: RECT) -> Self {
        Self {
            x: r.left,
            y: r.top,
            w: r.right - r.left,
            h: r.bottom - r.top,
        }
    }
}

impl Area {
    /// The part on `screen`, with the even size video encoders need.
    fn within(self, screen: Area) -> Self {
        let (x, y) = (self.x.max(screen.x), self.y.max(screen.y));
        let right = (self.x + self.w).min(screen.x + screen.w);
        let bottom = (self.y + self.h).min(screen.y + screen.h);
        Self {
            x,
            y,
            w: (right - x).max(0) & !1,
            h: (bottom - y).max(0) & !1,
        }
    }
}

/// Displays first, then open windows.
pub fn targets() -> Vec<Target> {
    let screens = screens();
    let mut out: Vec<Target> = screens
        .iter()
        .enumerate()
        .map(|(i, s)| Target {
            label: format!("Display {}  ({} x {})", i + 1, s.area.w, s.area.h),
            is_window: false,
            area: s.area.within(s.area),
            screen: s.clone(),
            window: 0,
        })
        .collect();
    let mut windows: Vec<HWND> = Vec::new();
    // SAFETY: the callback only runs during this call, while `windows` lives.
    unsafe {
        let _ = EnumWindows(Some(add_window), LPARAM(&mut windows as *mut _ as isize));
    }
    for hwnd in windows {
        let Some(title) = recordable(hwnd) else {
            continue;
        };
        let Some(screen) = screen_of(hwnd, &screens) else {
            continue;
        };
        out.push(Target {
            label: title,
            is_window: true,
            area: window_area(hwnd).unwrap_or(screen.area),
            screen,
            window: hwnd.0 as isize,
        });
    }
    out
}

fn screen_of(hwnd: HWND, screens: &[Screen]) -> Option<Screen> {
    // SAFETY: plain query on a window handle; stale handles just fail.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    screens
        .iter()
        .find(|s| s.handle == monitor.0 as isize)
        .cloned()
}

unsafe extern "system" fn add_window(hwnd: HWND, list: LPARAM) -> BOOL {
    // SAFETY: `list` is the Vec passed by `targets`, alive for the whole call.
    unsafe { (*(list.0 as *mut Vec<HWND>)).push(hwnd) };
    true.into()
}

unsafe extern "system" fn add_monitor(m: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
    // SAFETY: `list` is the Vec passed by `screens`, alive for the whole call.
    unsafe { (*(list.0 as *mut Vec<HMONITOR>)).push(m) };
    true.into()
}

fn screens() -> Vec<Screen> {
    let mut monitors: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback only runs during this call, while `monitors` lives.
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(add_monitor),
            LPARAM(&mut monitors as *mut _ as isize),
        );
    }
    let mut screens: Vec<Screen> = monitors
        .into_iter()
        .filter_map(|m| {
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let (mut dx, mut dy) = (96, 96);
            // SAFETY: all pointers are to live locals of the right type.
            unsafe {
                if !GetMonitorInfoW(m, &mut info).as_bool() {
                    return None;
                }
                let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            }
            Some(Screen {
                area: info.rcMonitor.into(),
                scale: dx as f64 / 96.0,
                handle: m.0 as isize,
                ..Default::default()
            })
        })
        .collect();
    find_outputs(&mut screens);
    screens
}

/// Fills in which graphics card drives each display.
fn find_outputs(screens: &mut [Screen]) {
    // SAFETY: ordinary COM calls; every interface is owned by these locals.
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return;
        };
        for a in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(a) else {
                return;
            };
            let vendor = adapter.GetDesc1().map_or(0, |d| d.VendorId);
            for o in 0.. {
                let Ok(output) = adapter.EnumOutputs(o) else {
                    break;
                };
                let Ok(desc) = output.GetDesc() else { continue };
                for s in screens
                    .iter_mut()
                    .filter(|s| s.handle == desc.Monitor.0 as isize)
                {
                    (s.adapter, s.output, s.vendor) = (a, o, vendor);
                }
            }
        }
    }
}

/// The title of a normal, visible window that is not ours.
fn recordable(hwnd: HWND) -> Option<String> {
    let mut text = [0u16; 256];
    let mut process = 0;
    let mut cloaked = 0u32;
    // SAFETY: queries on a window handle, writing to live locals.
    let len = unsafe {
        if !IsWindowVisible(hwnd).as_bool()
            || GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0
        {
            return None;
        }
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut _ as *mut c_void,
            size_of::<u32>() as u32,
        );
        GetWindowThreadProcessId(hwnd, Some(&mut process));
        GetWindowTextW(hwnd, &mut text)
    };
    if cloaked != 0 || process == std::process::id() || len <= 0 {
        return None;
    }
    let title = String::from_utf16_lossy(&text[..len as usize]);
    (title != "Program Manager").then_some(title)
}

/// The visible bounds, without the invisible resize border.
fn window_area(hwnd: HWND) -> Option<Area> {
    let mut r = RECT::default();
    // SAFETY: writes one RECT into a live local.
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut _ as *mut c_void,
            size_of::<RECT>() as u32,
        )
        .ok()?;
    }
    // Video encoders need an even size.
    let mut area = Area::from(r);
    (area.w, area.h) = (area.w & !1, area.h & !1);
    (area.w > 0 && area.h > 0).then_some(area)
}

/// Where the window is now, or `None` while it is minimised or gone.
pub fn window_corner(target: &Target) -> Option<(i32, i32)> {
    let hwnd = HWND(target.window as *mut c_void);
    // SAFETY: harmless on a stale handle.
    if unsafe { IsIconic(hwnd) }.as_bool() {
        return None;
    }
    window_area(hwnd).map(|a| (a.x, a.y))
}

/// Brings a window to the front, and finds out where it is by now.
pub fn prepare(target: &Target) -> Result<Target> {
    if !target.is_window {
        return Ok(target.clone());
    }
    let hwnd = HWND(target.window as *mut c_void);
    // SAFETY: harmless on a stale handle.
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            // Let the opening animation finish.
            thread::sleep(Duration::from_millis(400));
        }
        let _ = SetForegroundWindow(hwnd);
    }
    let gone = "that window is no longer open";
    Ok(Target {
        area: window_area(hwnd).context(gone)?,
        screen: screen_of(hwnd, &screens()).context(gone)?,
        ..target.clone()
    })
}

/// Makes Windows end `child` if this app dies, so that a crash can never
/// leave a hidden recording running.
pub fn tie_to_app(child: &Child) {
    // SAFETY: both handles are live. The job handle is left open on purpose:
    // Windows closes it when the app ends, which is what ends the child.
    unsafe {
        let Ok(job) = CreateJobObjectW(None, None) else {
            return;
        };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let _ = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const c_void,
            size_of_val(&info) as u32,
        );
        let _ = AssignProcessToJobObject(job, HANDLE(child.as_raw_handle()));
    }
}

/// Hides our own window from screen recordings (Windows 10 2004 and later).
pub fn exclude_from_capture(frame: &eframe::Frame, on: bool) {
    let Ok(handle) = frame.window_handle() else {
        return;
    };
    if let RawWindowHandle::Win32(h) = handle.as_raw() {
        let affinity = if on { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE };
        // SAFETY: this is our own live window.
        unsafe {
            let _ = SetWindowDisplayAffinity(HWND(h.hwnd.get() as *mut c_void), affinity);
        }
    }
}

/// Ways to capture, best first. Each is a full set of ffmpeg arguments.
pub fn methods(target: &Target, fps: u32) -> Vec<Method> {
    let s = &target.screen;
    let a = target.area.within(s.area);
    let (left, top) = (a.x - s.area.x, a.y - s.area.y);
    let stamp = stamp(fps);
    // The window by itself: whatever is in front of it is not recorded. If it
    // changes size, its top left corner stays put in the picture.
    let window = format!(
        "gfxcapture=hwnd={}:capture_border=1:capture_cursor=0:display_border=0:\
         max_framerate={fps}:width={}:height={}:resize_mode=crop",
        target.window as usize as u64, target.area.w, target.area.h,
    );
    // Windows.Graphics.Capture: modern, handles games and mixed graphics cards.
    let modern = format!(
        "gfxcapture=hmonitor={}:capture_cursor=0:display_border=0:max_framerate={fps}:\
         crop_left={left}:crop_top={top}:crop_right={}:crop_bottom={}",
        s.handle as usize as u64,
        s.area.w - left - a.w,
        s.area.h - top - a.h,
    );
    // Desktop duplication: works on Windows builds without the above.
    let duplication = format!(
        "ddagrab=output_idx={}:draw_mouse=0:framerate={fps}:offset_x={left}:offset_y={top}:\
         video_size={}x{}",
        s.output, a.w, a.h
    );
    let software = "hwdownload,format=bgra,scale=out_color_matrix=bt709:out_range=tv,\
                    format=yuv420p";
    let x264 = "-colorspace bt709 -color_range tv -c:v libx264 -preset ultrafast -crf 14";
    let hardware = match s.vendor {
        NVIDIA => Some("-c:v h264_nvenc -preset p4 -rc vbr -cq 17 -b:v 0"),
        AMD => Some("-c:v h264_amf -quality quality -rc cqp -qp_i 17 -qp_p 17"),
        _ => None,
    };
    let device = format!(
        "-init_hw_device d3d11va=gpu:{} -filter_hw_device gpu",
        s.adapter
    );
    let words = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
    let build = |graph: String, codec: &str| {
        let mut args = words(&device);
        args.extend([
            "-filter_complex".into(),
            graph + "[v]",
            "-map".into(),
            "[v]".into(),
        ]);
        args.extend(words(codec));
        args
    };
    let mut out = Vec::new();
    let mut add = |fast, slow, source: &str, area, follows_window| {
        let mut push = |name, args| {
            out.push(Method {
                name,
                args,
                area,
                follows_window,
            })
        };
        if let Some(codec) = hardware {
            push(fast, build(format!("{source},{stamp}"), codec));
        }
        push(slow, build(format!("{source},{stamp},{software}"), x264));
    };
    if target.is_window {
        add(
            "Window capture (hardware)",
            "Window capture",
            &window,
            target.area,
            true,
        );
    }
    add(
        "Windows capture (hardware)",
        "Windows capture",
        &modern,
        a,
        false,
    );
    add(
        "Desktop duplication (hardware)",
        "Desktop duplication",
        &duplication,
        a,
        false,
    );
    // Slow, but works nearly everywhere.
    let mut gdi = words(&format!(
        "-f gdigrab -draw_mouse 0 -framerate 30 -offset_x {} -offset_y {} -video_size {}x{} \
         -i desktop -vf",
        a.x, a.y, a.w, a.h
    ));
    gdi.push(format!(
        "{stamp},scale=out_color_matrix=bt709:out_range=tv,format=yuv420p"
    ));
    gdi.extend(words(x264));
    out.push(Method {
        name: "Basic capture",
        args: gdi,
        area: a,
        follows_window: false,
    });
    out
}

pub struct MouseReader {
    hand: HCURSOR,
    text: HCURSOR,
    button: i32,
    last: (i32, i32, bool),
    last_input: u32,
}

impl MouseReader {
    pub fn new() -> Result<Self> {
        // SAFETY: loads shared system cursors, which never need freeing.
        unsafe {
            // Forget the click on our own Start button.
            GetAsyncKeyState(1);
            GetAsyncKeyState(2);
            Ok(Self {
                hand: LoadCursorW(None, IDC_HAND)?,
                text: LoadCursorW(None, IDC_IBEAM)?,
                // Left-handed mice swap which physical button is the main one.
                button: if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
                    2
                } else {
                    1
                },
                last: (0, 0, false),
                last_input: last_input(),
            })
        }
    }

    pub fn read(&mut self) -> Mouse {
        let mut info = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: fills a live local and reads one mouse button's state.
        let state = unsafe {
            if GetCursorInfo(&mut info).is_err() {
                info.ptScreenPos = POINT {
                    x: self.last.0,
                    y: self.last.1,
                };
            }
            GetAsyncKeyState(self.button) as u16
        };
        let held = state & 0x8000 != 0;
        let now = (info.ptScreenPos.x, info.ptScreenPos.y, held);
        // Input that was not the mouse moving or clicking is typing (or
        // scrolling). Asking this way means key presses are never read.
        let input = last_input();
        let tapped = state & 1 != 0;
        let typed = input != self.last_input && now == self.last && !tapped;
        self.last_input = input;
        self.last = now;
        let shape = match info.hCursor {
            c if c == self.hand => CursorShape::Hand,
            c if c == self.text => CursorShape::Text,
            _ => CursorShape::Arrow,
        };
        Mouse {
            x: now.0,
            y: now.1,
            held,
            tapped,
            typed,
            shape,
        }
    }
}

fn last_input() -> u32 {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: fills a live local.
    unsafe {
        let _ = GetLastInputInfo(&mut info);
    }
    info.dwTime
}

pub const STOP_SHORTCUT: Option<&str> = Some("Ctrl + Shift + F9");

pub fn stop_shortcut_pressed() -> bool {
    // Ctrl, Shift and F9.
    // SAFETY: reads the state of three named keys.
    [0x11, 0x10, 0x78]
        .iter()
        .all(|&k| unsafe { GetAsyncKeyState(k) as u16 & 0x8000 != 0 })
}
