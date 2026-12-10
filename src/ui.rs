use crate::{
    editor::{self, CUSTOM_RESOLUTION, PRESET_HEIGHTS, Selection},
    media::{self, Audio, Codec, Container, ExportProgress, Media, Tools},
    native::{self, Control, Controls, Frame, rect},
    settings::Settings,
    timecode::Timecode,
};
use std::{
    cell::RefCell,
    ffi::OsString,
    io,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    ptr,
    sync::{
        Arc,
        atomic::Ordering,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::*,
        System::{
            LibraryLoader::GetModuleHandleW,
            SystemServices::{SS_CENTER, SS_ENDELLIPSIS, SS_PATHELLIPSIS},
        },
        UI::{
            Controls::{ICC_PROGRESS_CLASS, INITCOMMONCONTROLSEX, InitCommonControlsEx},
            HiDpi::{GetDpiForSystem, GetDpiForWindow},
            Input::KeyboardAndMouse::{ReleaseCapture, SetCapture},
            Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP},
            WindowsAndMessaging::*,
        },
    },
    w,
};

const OPEN: u16 = 100;
const SETTINGS: u16 = 101;
const START_TIME: u16 = 110;
const END_TIME: u16 = 115;
const MODE: u16 = 120;
const CONTAINER: u16 = 121;
const CODEC: u16 = 122;
const RESOLUTION: u16 = 123;
const WIDTH: u16 = 124;
const HEIGHT: u16 = 125;
const QUALITY: u16 = 126;
const BITRATE: u16 = 127;
const AUDIO: u16 = 128;
const FILENAME: u16 = 129;
const RESET_NAME: u16 = 130;
const FOLDER: u16 = 131;
const EXPORT: u16 = 132;
const CANCEL: u16 = 133;
const TIMER: usize = 1;

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

pub fn run() -> io::Result<()> {
    // The window, controls and message loop all belong to this thread.
    unsafe {
        let dpi = GetDpiForSystem().max(96);
        InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_PROGRESS_CLASS,
        });
        let instance = GetModuleHandleW(ptr::null());
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            hbrBackground: GetSysColorBrush(COLOR_BTNFACE),
            lpszClassName: w!("TrimVidEditor"),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(native::last_error());
        }
        let window = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            class.lpszClassName,
            w!("TrimVid"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            pixels(860, dpi),
            pixels(735, dpi),
            ptr::null_mut(),
            ptr::null_mut(),
            instance,
            ptr::null(),
        );
        if window.is_null() {
            return Err(native::last_error());
        }
        let app = App::new(window);
        APP.with(|slot| *slot.borrow_mut() = Some(app));
        DragAcceptFiles(window, 1);
        ShowWindow(window, SW_SHOW);
        let mut message = MSG::default();
        let result = loop {
            match GetMessageW(&mut message, ptr::null_mut(), 0, 0) {
                -1 => break Err(native::last_error()),
                0 => break Ok(()),
                _ if IsDialogMessageW(window, &message) == 0 => {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
                _ => {}
            }
        };
        APP.with(|slot| slot.borrow_mut().take());
        result
    }
}

extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            unsafe {
                let dc = BeginPaint(window, &mut paint);
                APP.with(|slot| {
                    if let Ok(slot) = slot.try_borrow()
                        && let Some(app) = slot.as_ref()
                    {
                        app.paint(dc);
                    }
                });
                EndPaint(window, &paint);
            }
            0
        }
        WM_GETMINMAXINFO => {
            let dpi = unsafe { GetDpiForWindow(window) }.max(96);
            // Windows passes a writable MINMAXINFO for this message.
            let info = unsafe { &mut *(lparam as *mut MINMAXINFO) };
            info.ptMinTrackSize.x = pixels(690, dpi);
            info.ptMinTrackSize.y = pixels(615, dpi);
            0
        }
        WM_SIZE | WM_DPICHANGED | WM_COMMAND | WM_TIMER | WM_DROPFILES | WM_LBUTTONDOWN
        | WM_LBUTTONUP | WM_MOUSEMOVE | WM_CAPTURECHANGED | WM_CLOSE => {
            // Programmatic control updates can send synchronous notifications.
            // Skip those notifications while the app is already handling an event.
            let handled = APP.with(|slot| {
                slot.try_borrow_mut()
                    .ok()
                    .and_then(|mut slot| {
                        slot.as_mut()
                            .map(|app| app.message(message, wparam, lparam))
                    })
                    .is_some()
            });
            if !handled && message == WM_CLOSE {
                unsafe { DefWindowProcW(window, message, wparam, lparam) }
            } else {
                0
            }
        }
        WM_DESTROY => {
            unsafe {
                KillTimer(window, TIMER);
                PostQuitMessage(0);
            }
            0
        }
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

fn pixels(value: i32, dpi: u32) -> i32 {
    ((i64::from(value) * i64::from(dpi) + 48) / 96) as i32
}

#[derive(Clone, Copy)]
struct Layout(u32);

impl Layout {
    fn bounds(self, [x, y, w, h]: [i32; 4]) -> RECT {
        RECT {
            left: pixels(x, self.0),
            top: pixels(y, self.0),
            right: pixels(x + w, self.0),
            bottom: pixels(y + h, self.0),
        }
    }

    fn place(self, placements: &[(Control, [i32; 4])]) {
        for (control, bounds) in placements {
            control.place(self.bounds(*bounds));
        }
    }
}

struct MarkerControls {
    group: Control,
    label: Control,
    seconds: Control,
    parts: [Control; 4],
    separators: [Control; 3],
}

impl MarkerControls {
    fn new(controls: &mut Controls, label: &str, id: u16) -> Self {
        Self {
            group: controls.group(label),
            label: controls.label("Absolute seconds", 0),
            seconds: controls.edit(id, false, 18, "Absolute seconds"),
            parts: std::array::from_fn(|i| {
                controls.edit(
                    id + 1 + i as u16,
                    true,
                    [7, 2, 2, 3][i],
                    ["hh", "mm", "ss", "ms"][i],
                )
            }),
            separators: [":", ":", "."].map(|sep| controls.label(sep, SS_CENTER)),
        }
    }

    fn layout(&self, l: Layout, x: i32, y: i32, width: i32) {
        l.place(&[
            (self.group, [x, y, width, 111]),
            (self.label, [x + 14, y + 22, 160, 16]),
            (self.seconds, [x + 14, y + 39, 249, 24]),
            (self.parts[0], [x + 14, y + 72, 57, 24]),
            (self.separators[0], [x + 71, y + 75, 13, 20]),
            (self.parts[1], [x + 84, y + 72, 43, 24]),
            (self.separators[1], [x + 127, y + 75, 13, 20]),
            (self.parts[2], [x + 140, y + 72, 43, 24]),
            (self.separators[2], [x + 183, y + 75, 13, 20]),
            (self.parts[3], [x + 196, y + 72, 67, 24]),
        ]);
    }

    fn fill(&self, time: Timecode) {
        self.seconds.set_text(&time.seconds());
        self.fill_parts(time);
    }

    fn fill_parts(&self, time: Timecode) {
        for (control, value) in self.parts.iter().zip(time.parts()) {
            control.set_text(&value);
        }
    }

    fn enable(&self, enabled: bool) {
        self.label.enable(enabled);
        self.seconds.enable(enabled);
        for control in self.parts {
            control.enable(enabled);
        }
    }
}

struct Output {
    group: Control,
    mode: (Control, Control),
    container: (Control, Control),
    codec: (Control, Control),
    resolution: (Control, Control),
    width: (Control, Control),
    height: (Control, Control),
    quality: (Control, Control),
    bitrate: (Control, Control),
    audio: (Control, Control),
    filename: (Control, Control),
    reset: Control,
    folder: Control,
    directory: Control,
}

impl Output {
    fn new(c: &mut Controls) -> Self {
        Self {
            group: c.group("Output"),
            mode: (
                c.label("Mode", 0),
                c.combo(MODE, &["Stream Copy", "Re-encode"]),
            ),
            container: (
                c.label("Container", 0),
                c.combo(CONTAINER, &Container::ALL.map(Container::label)),
            ),
            codec: (
                c.label("Video codec", 0),
                c.combo(CODEC, &Codec::ALL.map(Codec::label)),
            ),
            resolution: (
                c.label("Resolution", 0),
                c.combo(
                    RESOLUTION,
                    &[
                        "Original",
                        "854 × 480",
                        "1280 × 720",
                        "1920 × 1080",
                        "3840 × 2160",
                        "Custom",
                    ],
                ),
            ),
            width: (c.label("Width", 0), c.edit(WIDTH, true, 5, "Width")),
            height: (c.label("Height", 0), c.edit(HEIGHT, true, 5, "Height")),
            quality: (
                c.label("Video quality", 0),
                c.combo(QUALITY, &["Constant quality", "Target bitrate"]),
            ),
            bitrate: (c.label("kb/s", 0), c.edit(BITRATE, true, 6, "Bitrate")),
            audio: (
                c.label("Audio", 0),
                c.combo(AUDIO, &["AAC", "Copy", "None"]),
            ),
            filename: (
                c.label("Output file", 0),
                c.edit(FILENAME, false, 255, "Output filename"),
            ),
            reset: c.button("Reset to Automatic Name", RESET_NAME),
            folder: c.button("Choose Folder…", FOLDER),
            directory: c.label("", SS_PATHELLIPSIS),
        }
    }

    fn layout(&self, l: Layout, margin: i32, y: i32, w: i32) {
        let x = margin + 13;
        l.place(&[
            (self.group, [margin, y, w, 171]),
            (self.mode.0, [x, y + 23, 52, 20]),
            (self.mode.1, [x + 56, y + 20, 125, 165]),
            (self.container.0, [x + 197, y + 23, 65, 20]),
            (self.container.1, [x + 267, y + 20, 148, 165]),
            (self.codec.0, [x + 430, y + 23, 76, 20]),
            (self.codec.1, [x + 510, y + 20, 116, 165]),
            (self.resolution.0, [x, y + 52, 83, 18]),
            (self.resolution.1, [x + 84, y + 49, 141, 165]),
            (self.width.0, [x + 241, y + 52, 46, 18]),
            (self.width.1, [x + 289, y + 49, 66, 23]),
            (self.height.0, [x + 367, y + 52, 46, 18]),
            (self.height.1, [x + 415, y + 49, 66, 23]),
            (self.quality.0, [x, y + 81, 85, 19]),
            (self.quality.1, [x + 84, y + 78, 141, 145]),
            (self.bitrate.1, [x + 240, y + 78, 67, 23]),
            (self.bitrate.0, [x + 313, y + 81, 38, 18]),
            (self.audio.0, [x + 367, y + 81, 46, 18]),
            (self.audio.1, [x + 415, y + 78, 105, 145]),
            (self.filename.0, [x, y + 110, 81, 18]),
            (self.filename.1, [x + 84, y + 107, w - 281, 23]),
            (self.reset, [x + w - 188, y + 106, 161, 25]),
            (self.folder, [x, y + 136, 124, 25]),
            (self.directory, [x + 134, y + 141, w - 160, 19]),
        ]);
    }

    fn enable(&self, active: bool, selection: Option<&Selection>) {
        let reencode = active && selection.is_some_and(|s| s.options.reencode);
        let custom =
            reencode && selection.is_some_and(|s| s.resolution_choice == CUSTOM_RESOLUTION);
        let bitrate = reencode && self.quality.1.selection() == 1;
        for (pair, enabled) in [
            (self.mode, active),
            (self.container, active),
            (self.filename, active),
            (self.codec, reencode),
            (self.resolution, reencode),
            (self.quality, reencode),
            (self.audio, reencode),
            (self.width, custom),
            (self.height, custom),
            (self.bitrate, bitrate),
        ] {
            pair.0.enable(enabled);
            pair.1.enable(enabled);
        }
        self.folder.enable(active);
        self.directory.enable(active);
        self.reset
            .enable(active && selection.is_some_and(|s| !s.automatic_name));
    }

    fn set_dimensions(&self, (width, height): (u32, u32), skip: Option<u16>) {
        if skip != Some(WIDTH) {
            self.width.1.set_text(&width.to_string());
        }
        if skip != Some(HEIGHT) {
            self.height.1.set_text(&height.to_string());
        }
    }
}

type Worker<T> = Receiver<Result<T, String>>;

fn background<T: Send + 'static>(
    job: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Worker<T> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let _ = sender.send(job());
    });
    receiver
}

fn poll<T>(worker: &Worker<T>) -> Option<Result<T, String>> {
    match worker.try_recv() {
        Ok(value) => Some(value),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => {
            Some(Err("The background task stopped unexpectedly.".into()))
        }
    }
}

struct RunningExport {
    worker: Worker<bool>,
    progress: Arc<ExportProgress>,
    duration: u64,
    destination: PathBuf,
}

#[derive(Clone, Copy)]
enum Drag {
    Start,
    End,
    Cursor,
}

#[derive(PartialEq, Eq, Clone)]
struct PreviewKey {
    source: PathBuf,
    time: Timecode,
}

struct Preview {
    pending: Option<(PreviewKey, Worker<Frame>)>,
    requested: Option<PreviewKey>,
    frame: Option<Frame>,
    error: Option<String>,
    next_request: Instant,
}

impl Default for Preview {
    fn default() -> Self {
        Self {
            pending: None,
            requested: None,
            frame: None,
            error: None,
            next_request: Instant::now(),
        }
    }
}

struct App {
    window: HWND,
    controls: Controls,
    open: Control,
    settings_button: Control,
    source: Control,
    markers: [MarkerControls; 2],
    output: Output,
    start_export: Control,
    cancel: Control,
    progress: Control,
    status: Control,
    preview_area: Option<RECT>,
    timeline: RECT,
    dpi: u32,
    settings: Settings,
    selection: Option<Selection>,
    probe: Option<Worker<Media>>,
    export: Option<RunningExport>,
    preview: Preview,
    drag: Option<(Drag, i32)>,
    timer: bool,
    closing: bool,
}

impl App {
    fn new(window: HWND) -> Self {
        let dpi = unsafe { GetDpiForWindow(window) }.max(96);
        let mut controls = Controls::new(window, dpi);
        let open = controls.button("Open Video…", OPEN);
        let settings_button = controls.button("Settings…", SETTINGS);
        let source = controls.label("Open a video or drop one onto this window.", SS_ENDELLIPSIS);
        let markers = [
            MarkerControls::new(&mut controls, "Start", START_TIME),
            MarkerControls::new(&mut controls, "End", END_TIME),
        ];
        let output = Output::new(&mut controls);
        let start_export = controls.button("Start Processing", EXPORT);
        let cancel = controls.button("Cancel", CANCEL);
        let progress = controls.progress();
        let status = controls.label("", SS_ENDELLIPSIS);
        let settings = Settings::load().unwrap_or_else(|error| {
            status.set_text(&error);
            Settings::default()
        });
        let mut app = Self {
            window,
            controls,
            open,
            settings_button,
            source,
            markers,
            output,
            start_export,
            cancel,
            progress,
            status,
            preview_area: None,
            timeline: RECT::default(),
            dpi,
            settings,
            selection: None,
            probe: None,
            export: None,
            preview: Preview::default(),
            drag: None,
            timer: false,
            closing: false,
        };
        app.output.bitrate.1.set_text("4000");
        app.layout();
        app.enable();
        app
    }

    fn layout(&mut self) {
        let area = native::client_rect(self.window);
        let width = (area.right * 96 / self.dpi as i32).max(664);
        let height = (area.bottom * 96 / self.dpi as i32).max(570);
        let l = Layout(self.dpi);
        l.place(&[
            (self.open, [16, 13, 115, 28]),
            (self.settings_button, [139, 13, 88, 28]),
            (self.source, [243, 19, width - 259, 20]),
        ]);
        let preview_h = (height - 490).max(75);
        let mut y = 54;
        self.preview_area = self
            .settings
            .show_preview
            .then(|| l.bounds([16, y, width - 32, preview_h]));
        if self.preview_area.is_some() {
            y += preview_h + 9;
        }
        self.timeline = l.bounds([16, y, width - 32, 67]);
        y += 73;
        let group_width = (width - 44) / 2;
        self.markers[0].layout(l, 16, y, group_width);
        self.markers[1].layout(l, 28 + group_width, y, group_width);
        y += 119;
        self.output.layout(l, 16, y, width - 32);
        y += 179;
        l.place(&[
            (self.start_export, [16, y, 136, 27]),
            (self.cancel, [161, y, 74, 27]),
            (self.progress, [244, y + 4, width - 260, 20]),
            (self.status, [16, y + 32, width - 32, 23]),
        ]);
        native::invalidate(self.window, None, true);
    }

    fn enable(&self) {
        let idle = self.probe.is_none() && self.export.is_none() && !self.closing;
        self.open.enable(idle);
        self.settings_button.enable(idle);
        let active = idle && self.selection.is_some();
        for marker in &self.markers {
            marker.enable(active);
        }
        self.output.enable(active, self.selection.as_ref());
        self.start_export.enable(
            active
                && self
                    .selection
                    .as_ref()
                    .is_some_and(|s| !s.invalid_time.iter().any(|invalid| *invalid)),
        );
        let exporting = self.export.is_some();
        self.cancel.enable(exporting && !self.closing);
        self.progress.enable(exporting);
    }

    fn message(&mut self, message: u32, wparam: WPARAM, lparam: LPARAM) {
        match message {
            WM_SIZE => self.layout(),
            WM_DPICHANGED => {
                self.dpi = (wparam & 0xffff) as u32;
                self.controls.update_font(self.dpi);
                // The suggested bounds are valid until this event returns.
                let bounds = unsafe { &*(lparam as *const RECT) };
                unsafe {
                    SetWindowPos(
                        self.window,
                        ptr::null_mut(),
                        bounds.left,
                        bounds.top,
                        bounds.right - bounds.left,
                        bounds.bottom - bounds.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                self.layout();
            }
            WM_COMMAND => self.command((wparam & 0xffff) as u16, ((wparam >> 16) & 0xffff) as u32),
            WM_TIMER => self.tick(),
            WM_DROPFILES => {
                let file = read_drop(wparam as HDROP);
                if self.probe.is_none()
                    && self.export.is_none()
                    && let Some(file) = file
                {
                    self.open_file(file);
                }
            }
            WM_LBUTTONDOWN => self.begin_drag(mouse_position(lparam)),
            WM_LBUTTONUP => {
                if self.drag.is_some() {
                    self.move_drag(mouse_position(lparam).0);
                    self.drag = None;
                    unsafe {
                        ReleaseCapture();
                    }
                }
            }
            WM_MOUSEMOVE if self.drag.is_some() => self.move_drag(mouse_position(lparam).0),
            WM_CAPTURECHANGED => self.drag = None,
            WM_CLOSE => {
                if let Some(export) = &self.export {
                    self.closing = true;
                    export.progress.cancel.store(true, Ordering::Relaxed);
                    self.cancel.enable(false);
                    self.status.set_text("Cancelling export…");
                } else {
                    unsafe {
                        DestroyWindow(self.window);
                    }
                }
            }
            _ => {}
        }
    }

    fn command(&mut self, id: u16, code: u32) {
        if code == BN_CLICKED && id == CANCEL {
            if let Some(export) = &self.export {
                export.progress.cancel.store(true, Ordering::Relaxed);
                self.cancel.enable(false);
                self.status.set_text("Cancelling export…");
            }
            return;
        }
        if self.probe.is_some() || self.export.is_some() {
            return;
        }
        match (id, code) {
            (OPEN, BN_CLICKED) => {
                if let Some(file) = rfd::FileDialog::new().pick_file() {
                    self.open_file(file);
                }
            }
            (SETTINGS, BN_CLICKED) => self.settings_menu(),
            (START_TIME..=119, EN_CHANGE) => self.edit_time(id),
            (FILENAME, EN_CHANGE) => {
                if let Some(selection) = &mut self.selection {
                    selection.filename = self.output.filename.1.text();
                    selection.automatic_name = false;
                    self.output.reset.enable(true);
                }
            }
            (RESET_NAME, BN_CLICKED) => {
                if let Some(selection) = &mut self.selection {
                    selection.automatic_name = true;
                    selection.update_filename();
                    self.output.filename.1.set_text(&selection.filename);
                    self.output.reset.enable(false);
                }
            }
            (FOLDER, BN_CLICKED) => {
                if let Some(selection) = &mut self.selection
                    && let Some(folder) = rfd::FileDialog::new()
                        .set_directory(&selection.directory)
                        .pick_folder()
                {
                    selection.directory = folder;
                    self.output
                        .directory
                        .set_text(&selection.directory.to_string_lossy());
                }
            }
            (MODE | CONTAINER | CODEC | RESOLUTION | QUALITY | AUDIO, CBN_SELCHANGE) => {
                self.edit_options()
            }
            (WIDTH | HEIGHT, EN_CHANGE) => self.edit_resolution(id),
            (WIDTH | HEIGHT, EN_KILLFOCUS) => {
                if let Some(resolution) = self
                    .selection
                    .as_ref()
                    .and_then(|selection| selection.custom)
                {
                    self.output.set_dimensions(resolution, None);
                }
            }
            (BITRATE, EN_CHANGE) => {
                if let Some(selection) = &mut self.selection {
                    selection.bitrate = self
                        .output
                        .bitrate
                        .1
                        .text()
                        .parse::<u32>()
                        .ok()
                        .filter(|value| (1..=200_000).contains(value));
                }
            }
            (EXPORT, BN_CLICKED) => self.start_processing(),
            _ => {}
        }
    }

    fn tools(&self) -> Tools {
        Tools(self.settings.ffmpeg_folder.clone())
    }

    fn open_file(&mut self, path: PathBuf) {
        let tools = self.tools();
        self.probe = Some(background(move || media::probe(&tools, path)));
        self.status.set_text("Reading video information…");
        self.enable();
        self.schedule(true);
    }

    fn install_media(&mut self, media: Media) {
        self.source.set_text(&format!(
            "{}   ({} × {})",
            media.path.file_name().unwrap_or_default().to_string_lossy(),
            media.width,
            media.height
        ));
        let selection = Selection::new(media);
        for (control, time) in self.markers.iter().zip([selection.start, selection.end]) {
            control.fill(time);
        }
        self.output.filename.1.set_text(&selection.filename);
        self.output
            .directory
            .set_text(&selection.directory.to_string_lossy());
        let mut resolutions = vec![format!(
            "Original ({} × {})",
            selection.media.width, selection.media.height
        )];
        resolutions.extend((0..PRESET_HEIGHTS.len()).map(|index| {
            selection
                .preset(index)
                .map_or_else(|| "Unavailable".to_owned(), |(w, h)| format!("{w} × {h}"))
        }));
        resolutions.push("Custom".into());
        self.output
            .resolution
            .1
            .set_options(&resolutions.iter().map(String::as_str).collect::<Vec<_>>());
        self.output
            .set_dimensions((selection.media.width, selection.media.height), None);
        for combo in [
            self.output.mode.1,
            self.output.container.1,
            self.output.codec.1,
            self.output.quality.1,
        ] {
            combo.select(0);
        }
        let audio = if selection
            .options
            .container
            .extension(&selection.media.path)
            .eq_ignore_ascii_case("webm")
        {
            "Opus"
        } else {
            "AAC"
        };
        self.output.audio.1.set_options(&[audio, "Copy", "None"]);
        self.output.bitrate.1.set_text("4000");
        self.preview.requested = None;
        self.preview.frame = None;
        self.preview.error = None;
        self.selection = Some(selection);
        self.status
            .set_text("Stream Copy can start at an earlier keyframe.");
        native::invalidate(self.window, None, true);
    }

    fn edit_time(&mut self, id: u16) {
        let index = usize::from(id >= END_TIME);
        let absolute = matches!(id, START_TIME | END_TIME);
        let control = &self.markers[index];
        let Some(selection) = &mut self.selection else {
            return;
        };
        let time = if absolute {
            Timecode::from_seconds(&control.seconds.text())
        } else {
            Timecode::from_parts(&control.parts.map(Control::text))
        };
        if let Some(time) = time.filter(|time| selection.valid_time(index, *time)) {
            selection.set_marker(index, time);
            if absolute {
                control.fill_parts(time);
            } else {
                control.seconds.set_text(&time.seconds());
            }
            self.output.filename.1.set_text(&selection.filename);
            self.status.set_text("");
            self.refresh_timeline();
        } else {
            selection.invalid_time[index] = true;
            self.status
                .set_text("Use a time within the video and keep Start before End.");
        }
        self.enable();
    }

    fn edit_options(&mut self) {
        let Some(selection) = &mut self.selection else {
            return;
        };
        let old_container = selection.options.container;
        let old_choice = selection.resolution_choice;
        selection.options.reencode = self.output.mode.1.selection() == 1;
        selection.options.container = Container::ALL[self.output.container.1.selection()];
        selection.options.codec = Codec::ALL[self.output.codec.1.selection()];
        selection.options.audio =
            [Audio::Encode, Audio::Copy, Audio::None][self.output.audio.1.selection()];
        selection.resolution_choice = self.output.resolution.1.selection();
        if selection.options.container != old_container {
            let encoder = if selection
                .options
                .container
                .extension(&selection.media.path)
                .eq_ignore_ascii_case("webm")
            {
                "Opus"
            } else {
                "AAC"
            };
            let audio = self.output.audio.1.selection();
            self.output.audio.1.set_options(&[encoder, "Copy", "None"]);
            self.output.audio.1.select(audio);
        }
        if selection.resolution_choice != old_choice {
            let dimensions = match selection.resolution_choice {
                0 => Some((selection.media.width, selection.media.height)),
                CUSTOM_RESOLUTION => {
                    selection.custom = Some(selection.last_custom);
                    selection.custom
                }
                index => selection.preset(index - 1),
            };
            if let Some(dimensions) = dimensions {
                self.output.set_dimensions(dimensions, None);
            } else {
                self.output.width.1.set_text("");
                self.output.height.1.set_text("");
            }
        }
        selection.update_filename();
        self.output.filename.1.set_text(&selection.filename);
        if !selection.invalid_time.iter().any(|invalid| *invalid) {
            self.status.set_text(if selection.options.reencode {
                ""
            } else {
                "Stream Copy can start at an earlier keyframe."
            });
        }
        self.enable();
    }

    fn edit_resolution(&mut self, id: u16) {
        let Some(selection) = &mut self.selection else {
            return;
        };
        let text = if id == WIDTH {
            self.output.width.1.text()
        } else {
            self.output.height.1.text()
        };
        selection.custom = text.parse::<u32>().ok().and_then(|value| {
            editor::resolution(selection.media.display_ratio, value, id == WIDTH)
        });
        if let Some(dimensions) = selection.custom {
            selection.last_custom = dimensions;
            self.output.set_dimensions(dimensions, Some(id));
            self.status.set_text("");
        } else {
            self.status
                .set_text("Enter a valid width or height. TrimVid keeps the source aspect ratio.");
        }
    }

    fn start_processing(&mut self) {
        let Some(selection) = &self.selection else {
            return;
        };
        match selection.export(self.output.quality.1.selection() == 1) {
            Err(error) => self.status.set_text(&error),
            Ok(job) => {
                let tools = self.tools();
                let progress = Arc::new(ExportProgress::default());
                let shared = Arc::clone(&progress);
                let duration = job.end.0 - job.start.0;
                let destination = job.destination.clone();
                let worker = background(move || media::export(&tools, &job, &shared));
                self.export = Some(RunningExport {
                    worker,
                    progress,
                    duration,
                    destination,
                });
                self.progress.set_progress(0);
                self.status.set_text("Processing video…");
                self.enable();
                self.schedule(true);
            }
        }
    }

    fn settings_menu(&mut self) {
        let (preview, folder, reset, open) = (1, 2, 3, 4);
        let choice = unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            let checked = if self.settings.show_preview {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
            AppendMenuW(menu, MF_STRING | checked, preview, w!("Show Preview"));
            AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
            AppendMenuW(menu, MF_STRING, folder, w!("Choose FFmpeg Folder…"));
            let auto = if self.settings.ffmpeg_folder.is_some() {
                MF_ENABLED
            } else {
                MF_GRAYED
            };
            AppendMenuW(
                menu,
                MF_STRING | auto,
                reset,
                w!("Use Automatic FFmpeg Search"),
            );
            AppendMenuW(menu, MF_STRING, open, w!("Open Settings Folder"));
            let mut anchor = RECT::default();
            GetWindowRect(self.settings_button.0, &mut anchor);
            let command = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
                anchor.left,
                anchor.bottom,
                0,
                self.window,
                ptr::null(),
            );
            DestroyMenu(menu);
            command as usize
        };
        let changed = if choice == preview {
            self.settings.show_preview = !self.settings.show_preview;
            self.preview.frame = None;
            self.preview.requested = None;
            self.preview.error = None;
            self.layout();
            true
        } else if choice == folder {
            if let Some(path) = rfd::FileDialog::new().pick_folder() {
                if [path.join("ffmpeg.exe"), path.join("ffprobe.exe")]
                    .iter()
                    .all(|path| path.is_file())
                {
                    self.settings.ffmpeg_folder = Some(path);
                    self.preview.requested = None;
                    true
                } else {
                    self.status
                        .set_text("Choose a folder containing both ffmpeg.exe and ffprobe.exe.");
                    false
                }
            } else {
                false
            }
        } else if choice == reset {
            self.settings.ffmpeg_folder = None;
            self.preview.requested = None;
            true
        } else {
            if choice == open
                && let Err(error) = Settings::open_folder()
            {
                self.status
                    .set_text(&format!("Could not open settings folder: {error}"));
            }
            false
        };
        if changed {
            self.schedule(self.settings.show_preview || self.preview.pending.is_some());
            if let Err(error) = self.settings.save() {
                self.status
                    .set_text(&format!("Could not save settings: {error}"));
            }
        }
    }

    fn schedule(&mut self, active: bool) {
        if active != self.timer {
            unsafe {
                if active {
                    SetTimer(self.window, TIMER, 40, None);
                } else {
                    KillTimer(self.window, TIMER);
                }
            }
            self.timer = active;
        }
    }

    fn tick(&mut self) {
        if let Some(result) = self.probe.as_ref().and_then(poll) {
            self.probe = None;
            match result {
                Ok(media) => self.install_media(media),
                Err(error) => self.status.set_text(&error),
            }
            self.enable();
        }
        if let Some(export) = &self.export {
            if let Some(result) = poll(&export.worker) {
                match result {
                    Ok(true) => {
                        self.progress.set_progress(100);
                        self.status
                            .set_text(&format!("Saved {}", export.destination.display()));
                    }
                    Ok(false) => {
                        self.progress.set_progress(0);
                        self.status.set_text("Export cancelled.");
                    }
                    Err(error) => {
                        self.progress.set_progress(0);
                        self.status.set_text(&error);
                    }
                }
                self.export = None;
                self.enable();
                if self.closing {
                    unsafe {
                        DestroyWindow(self.window);
                    }
                    return;
                }
            } else {
                let progress = export.progress.millis.load(Ordering::Relaxed);
                self.progress.set_progress(
                    (u128::from(progress) * 100 / u128::from(export.duration)).min(99) as usize,
                );
            }
        }
        let preview_waiting = self.poll_preview();
        self.schedule(preview_waiting || self.probe.is_some() || self.export.is_some());
    }

    fn poll_preview(&mut self) -> bool {
        let desired = self
            .selection
            .as_ref()
            .filter(|_| self.settings.show_preview)
            .map(|selection| PreviewKey {
                source: selection.media.path.clone(),
                time: Timecode(selection.cursor.0.min(selection.media.duration.0 - 1)),
            });
        if let Some((key, worker)) = &self.preview.pending
            && let Some(result) = poll(worker)
        {
            if Some(key) == desired.as_ref() && self.preview.requested.as_ref() == Some(key) {
                match result {
                    Ok(frame) => {
                        self.preview.frame = Some(frame);
                        self.preview.error = None;
                    }
                    Err(error) => {
                        self.preview.frame = None;
                        self.preview.error = Some(error);
                    }
                }
                native::invalidate(self.window, self.preview_area.as_ref(), false);
            } else if self.preview.requested.as_ref() == Some(key) {
                self.preview.requested = None;
            }
            self.preview.pending = None;
        }
        if let Some(desired) = desired
            && self.preview.pending.is_none()
            && self.preview.requested.as_ref() != Some(&desired)
        {
            if Instant::now() < self.preview.next_request {
                return true;
            }
            self.preview.requested = Some(desired.clone());
            self.preview.next_request = Instant::now() + Duration::from_millis(120);
            let tools = self.tools();
            self.preview.pending = Some((
                desired.clone(),
                background(move || {
                    media::preview(&tools, &desired.source, desired.time).map(Frame::new)
                }),
            ));
        }
        self.preview.pending.is_some()
    }

    fn timeline_axis(&self) -> (i32, i32, i32) {
        let pad = pixels(12, self.dpi);
        (
            self.timeline.left + pad,
            self.timeline.right - pad,
            self.timeline.top + pixels(34, self.dpi),
        )
    }

    fn refresh_timeline(&mut self) {
        native::invalidate(self.window, Some(&self.timeline), false);
        self.schedule(
            self.settings.show_preview
                || self.preview.pending.is_some()
                || self.probe.is_some()
                || self.export.is_some(),
        );
    }

    fn begin_drag(&mut self, (x, y): (i32, i32)) {
        let (left, right, axis) = self.timeline_axis();
        let pad = pixels(12, self.dpi);
        if x < left - pad
            || x > right + pad
            || (y - axis).abs() > pad
            || self.export.is_some()
            || self.probe.is_some()
        {
            return;
        }
        let Some(selection) = &mut self.selection else {
            return;
        };
        let marker_x = |time| timeline_x(left, right, selection.media.duration, time);
        let near_start = (marker_x(selection.start) - x).abs() <= pad;
        let near_end = (marker_x(selection.end) - x).abs() <= pad;
        let drag = match (near_start, near_end) {
            (true, false) => Drag::Start,
            (false, true) => Drag::End,
            (true, true) if y <= axis => Drag::Start,
            (true, true) => Drag::End,
            _ => Drag::Cursor,
        };
        let offset = match drag {
            Drag::Start => {
                selection.cursor = selection.start;
                x - marker_x(selection.start)
            }
            Drag::End => {
                selection.cursor = selection.end;
                x - marker_x(selection.end)
            }
            Drag::Cursor => 0,
        };
        self.drag = Some((drag, offset));
        unsafe {
            SetCapture(self.window);
        }
        if matches!(drag, Drag::Cursor) {
            self.move_drag(x);
        }
        self.refresh_timeline();
    }

    fn move_drag(&mut self, x: i32) {
        let (left, right, _) = self.timeline_axis();
        let Some((drag, offset)) = self.drag else {
            return;
        };
        let Some(selection) = &mut self.selection else {
            return;
        };
        let cursor = x - offset;
        if !matches!(drag, Drag::Cursor)
            && cursor == timeline_x(left, right, selection.media.duration, selection.cursor)
        {
            return;
        }
        let time = ((cursor - left) as f64 / (right - left) as f64).clamp(0.0, 1.0)
            * selection.media.duration.0 as f64;
        let time = Timecode(time.round() as u64);
        match drag {
            Drag::Cursor => selection.cursor = time,
            Drag::Start | Drag::End => {
                let index = usize::from(matches!(drag, Drag::End));
                let value = if index == 0 {
                    time.0.min(selection.end.0 - 1)
                } else {
                    time.0.max(selection.start.0 + 1)
                };
                selection.set_marker(index, Timecode(value));
                self.markers[index].fill(Timecode(value));
                self.output.filename.1.set_text(&selection.filename);
                self.enable();
            }
        }
        self.refresh_timeline();
    }

    fn paint(&self, dc: HDC) {
        let previous_font = unsafe { SelectObject(dc, self.controls.font()) };
        if let Some(area) = self.preview_area {
            native::fill(dc, &area, COLOR_WINDOW);
            if let Some(frame) = &self.preview.frame {
                frame.draw(dc, area);
            } else {
                let text = self
                    .preview
                    .error
                    .as_deref()
                    .unwrap_or(if self.selection.is_some() {
                        "Loading preview…"
                    } else {
                        "Video preview"
                    });
                native::draw_text(
                    dc,
                    area,
                    text,
                    COLOR_WINDOWTEXT,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                );
            }
        }
        native::fill(dc, &self.timeline, COLOR_BTNFACE);
        let (left, right, axis) = self.timeline_axis();
        let unit = pixels(1, self.dpi).max(1);
        native::fill(
            dc,
            &rect(left, axis - 2 * unit, right - left, 4 * unit),
            COLOR_BTNSHADOW,
        );
        if let Some(selection) = &self.selection {
            let to_x = |time| timeline_x(left, right, selection.media.duration, time);
            let (start, end, position) = (
                to_x(selection.start),
                to_x(selection.end),
                to_x(selection.cursor),
            );
            native::fill(
                dc,
                &rect(start, axis - 2 * unit, (end - start).max(unit), 4 * unit),
                COLOR_HIGHLIGHT,
            );
            native::fill(
                dc,
                &rect(position - unit, axis - 10 * unit, 2 * unit, 20 * unit),
                COLOR_WINDOWTEXT,
            );
            native::fill(
                dc,
                &rect(start - 5 * unit, axis - 12 * unit, 10 * unit, 10 * unit),
                COLOR_HIGHLIGHT,
            );
            native::fill(
                dc,
                &rect(end - 5 * unit, axis + 2 * unit, 10 * unit, 10 * unit),
                COLOR_HIGHLIGHT,
            );
            let row = |top| rect(left, top, right - left, pixels(19, self.dpi));
            native::draw_text(
                dc,
                row(self.timeline.top),
                &format!("Position   {}", selection.cursor.clock(":")),
                COLOR_BTNTEXT,
                DT_LEFT | DT_SINGLELINE,
            );
            native::draw_text(
                dc,
                row(axis + pixels(13, self.dpi)),
                "00:00:00.000",
                COLOR_BTNTEXT,
                DT_LEFT | DT_SINGLELINE,
            );
            native::draw_text(
                dc,
                row(axis + pixels(13, self.dpi)),
                &selection.media.duration.clock(":"),
                COLOR_BTNTEXT,
                DT_RIGHT | DT_SINGLELINE,
            );
        }
        unsafe {
            SelectObject(dc, previous_font);
        }
    }
}

fn timeline_x(left: i32, right: i32, duration: Timecode, time: Timecode) -> i32 {
    left + ((right - left) as f64 * time.0 as f64 / duration.0 as f64).round() as i32
}

fn mouse_position(lparam: LPARAM) -> (i32, i32) {
    (i32::from(lparam as i16), i32::from((lparam >> 16) as i16))
}

fn read_drop(drop: HDROP) -> Option<PathBuf> {
    // The shell owns this HDROP until DragFinish.
    unsafe {
        let length = DragQueryFileW(drop, 0, ptr::null_mut(), 0);
        let mut buffer = vec![0; length as usize + 1];
        let written = DragQueryFileW(drop, 0, buffer.as_mut_ptr(), length + 1);
        DragFinish(drop);
        (written > 0).then(|| PathBuf::from(OsString::from_wide(&buffer[..written as usize])))
    }
}
