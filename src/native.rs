use std::{io, ptr};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM},
        Graphics::Gdi::*,
        System::{LibraryLoader::GetModuleHandleW, SystemServices::SS_NOPREFIX},
        UI::{
            Controls::{EM_SETCUEBANNER, EM_SETLIMITTEXT, PBM_SETPOS, PROGRESS_CLASSW},
            HiDpi::{GetDpiForWindow, SystemParametersInfoForDpi},
            Input::KeyboardAndMouse::EnableWindow,
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    w,
};

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[derive(Clone, Copy)]
pub struct Control(pub HWND);

pub struct Controls {
    parent: HWND,
    font: HFONT,
    handles: Vec<Control>,
}

impl Controls {
    pub fn new(parent: HWND, dpi: u32) -> Self {
        Self {
            parent,
            font: system_font(dpi),
            handles: Vec::new(),
        }
    }

    fn add(
        &mut self,
        class: *const u16,
        title: &str,
        style: u32,
        ex_style: u32,
        id: u16,
    ) -> Control {
        let title = wide(title);
        // The strings stay alive for CreateWindowExW, and the parent owns its child windows.
        let handle = unsafe {
            CreateWindowExW(
                ex_style,
                class,
                title.as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | style,
                0,
                0,
                0,
                0,
                self.parent,
                id as usize as HMENU,
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            )
        };
        let control = Control(handle);
        control.send(WM_SETFONT, self.font as usize, 0);
        self.handles.push(control);
        control
    }

    pub fn button(&mut self, title: &str, id: u16) -> Control {
        self.add(
            w!("BUTTON"),
            title,
            WS_TABSTOP | BS_PUSHBUTTON as u32,
            0,
            id,
        )
    }

    pub fn label(&mut self, title: &str, style: u32) -> Control {
        self.add(w!("STATIC"), title, SS_NOPREFIX | style, 0, 0)
    }

    pub fn group(&mut self, title: &str) -> Control {
        let group = self.add(
            w!("BUTTON"),
            title,
            BS_GROUPBOX as u32,
            WS_EX_TRANSPARENT,
            0,
        );
        // Keep the native group control and replace only its paint handler.
        unsafe { SetWindowSubclass(group.0, Some(group_frame_proc), 0, 0) };
        group
    }

    pub fn edit(&mut self, id: u16, numeric: bool, limit: usize, hint: &str) -> Control {
        let style = ES_AUTOHSCROLL | if numeric { ES_NUMBER } else { 0 };
        let control = self.add(
            w!("EDIT"),
            "",
            WS_TABSTOP | style as u32,
            WS_EX_CLIENTEDGE,
            id,
        );
        control.send(EM_SETLIMITTEXT, limit, 0);
        control.send(EM_SETCUEBANNER, 0, wide(hint).as_ptr() as isize);
        control
    }

    pub fn combo(&mut self, id: u16, options: &[&str]) -> Control {
        let control = self.add(
            w!("COMBOBOX"),
            "",
            WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
            0,
            id,
        );
        control.set_options(options);
        control
    }

    pub fn progress(&mut self) -> Control {
        self.add(PROGRESS_CLASSW, "", 0, 0, 0)
    }

    pub fn font(&self) -> HFONT {
        self.font
    }

    pub fn update_font(&mut self, dpi: u32) {
        let new_font = system_font(dpi);
        for control in &self.handles {
            control.send(WM_SETFONT, new_font as usize, 1);
        }
        delete_font(self.font);
        self.font = new_font;
    }
}

unsafe extern "system" fn group_frame_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    unsafe {
        match message {
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(window, &mut paint);
                draw_group_frame(window, dc);
                EndPaint(window, &paint);
                return 0;
            }
            WM_PRINTCLIENT => {
                draw_group_frame(window, wparam as HDC);
                return 0;
            }
            WM_NCDESTROY => {
                RemoveWindowSubclass(window, Some(group_frame_proc), id);
            }
            _ => {}
        }
        DefSubclassProc(window, message, wparam, lparam)
    }
}

fn draw_group_frame(window: HWND, dc: HDC) {
    let caption = Control(window).text();
    let text = wide(&caption);
    let bounds = client_rect(window);
    let dpi = unsafe { GetDpiForWindow(window) }.max(96) as i32;
    let inset = dpi * 8 / 96;
    let gap = dpi * 3 / 96;
    let mut extent = SIZE::default();
    unsafe {
        let font = SendMessageW(window, WM_GETFONT, 0, 0) as HFONT;
        let previous = SelectObject(dc, font);
        GetTextExtentPoint32W(dc, text.as_ptr(), (text.len() - 1) as i32, &mut extent);
        let frame = RECT {
            top: extent.cy / 2,
            ..bounds
        };
        FrameRect(dc, &frame, GetSysColorBrush(COLOR_GRAYTEXT));
        fill(
            dc,
            &rect(inset - gap, 0, extent.cx + 2 * gap, extent.cy),
            COLOR_BTNFACE,
        );
        draw_text(
            dc,
            rect(inset, 0, extent.cx, extent.cy),
            &caption,
            COLOR_BTNTEXT,
            DT_SINGLELINE,
        );
        if !previous.is_null() {
            SelectObject(dc, previous);
        }
    }
}

impl Drop for Controls {
    fn drop(&mut self) {
        delete_font(self.font);
    }
}

impl Control {
    fn send(self, message: u32, wparam: usize, lparam: isize) -> isize {
        // Messages that accept string pointers consume or copy them synchronously.
        unsafe { SendMessageW(self.0, message, wparam, lparam) }
    }

    pub fn place(self, bounds: RECT) {
        unsafe {
            MoveWindow(
                self.0,
                bounds.left,
                bounds.top,
                bounds.right - bounds.left,
                bounds.bottom - bounds.top,
                1,
            );
        }
    }

    pub fn enable(self, state: bool) {
        unsafe {
            EnableWindow(self.0, state.into());
        }
    }
    pub fn text(self) -> String {
        unsafe {
            let length = GetWindowTextLengthW(self.0);
            let mut buffer = vec![0; length as usize + 1];
            let actual = GetWindowTextW(self.0, buffer.as_mut_ptr(), length + 1);
            String::from_utf16_lossy(&buffer[..actual as usize])
        }
    }

    pub fn set_text(self, value: &str) {
        if self.text() != value {
            unsafe {
                SetWindowTextW(self.0, wide(value).as_ptr());
            }
        }
    }

    pub fn selection(self) -> usize {
        usize::try_from(self.send(CB_GETCURSEL, 0, 0)).unwrap_or_default()
    }

    pub fn select(self, value: usize) {
        self.send(CB_SETCURSEL, value, 0);
    }

    pub fn set_options(self, options: &[&str]) {
        self.send(CB_RESETCONTENT, 0, 0);
        for option in options {
            self.send(CB_ADDSTRING, 0, wide(option).as_ptr() as isize);
        }
        self.select(0);
    }

    pub fn set_progress(self, value: usize) {
        self.send(PBM_SETPOS, value, 0);
    }
}

pub fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

fn system_font(dpi: u32) -> HFONT {
    let mut metrics = NONCLIENTMETRICSW {
        cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
        ..Default::default()
    };
    // Windows fills the structure with the configured system message font.
    let result = unsafe {
        SystemParametersInfoForDpi(
            SPI_GETNONCLIENTMETRICS,
            metrics.cbSize,
            (&mut metrics as *mut NONCLIENTMETRICSW).cast(),
            0,
            dpi,
        )
    };
    if result != 0 {
        let font = unsafe { CreateFontIndirectW(&metrics.lfMessageFont) };
        if !font.is_null() {
            return font;
        }
    }
    unsafe { GetStockObject(DEFAULT_GUI_FONT) as HFONT }
}

fn delete_font(font: HFONT) {
    unsafe {
        if font != GetStockObject(DEFAULT_GUI_FONT) {
            DeleteObject(font);
        }
    }
}

pub fn client_rect(window: HWND) -> RECT {
    let mut area = RECT::default();
    unsafe {
        GetClientRect(window, &mut area);
    }
    area
}

pub fn invalidate(window: HWND, bounds: Option<&RECT>, erase: bool) {
    unsafe {
        InvalidateRect(
            window,
            bounds.map_or(ptr::null(), ptr::from_ref),
            erase.into(),
        );
    }
}

pub fn fill(dc: HDC, rect: &RECT, color: SYS_COLOR_INDEX) {
    unsafe {
        FillRect(dc, rect, GetSysColorBrush(color));
    }
}

pub fn draw_text(dc: HDC, mut rect: RECT, text: &str, color: SYS_COLOR_INDEX, style: u32) {
    unsafe {
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, GetSysColor(color));
        DrawTextW(dc, wide(text).as_ptr(), -1, &mut rect, DT_NOPREFIX | style);
    }
}

pub struct Frame {
    pub width: i32,
    pub height: i32,
    pixels: Vec<u8>,
}

impl Frame {
    pub fn new(frame: image::RgbaImage) -> Self {
        let (width, height) = frame.dimensions();
        let mut pixels = frame.into_raw();
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Self {
            width: width as i32,
            height: height as i32,
            pixels,
        }
    }

    pub fn draw(&self, dc: HDC, area: RECT) {
        let (width, height) = (area.right - area.left, area.bottom - area.top);
        let scale = (f64::from(width) / f64::from(self.width))
            .min(f64::from(height) / f64::from(self.height));
        let (w, h) = (
            (f64::from(self.width) * scale) as i32,
            (f64::from(self.height) * scale) as i32,
        );
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: self.width,
                biHeight: -self.height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        // The frame holds one tightly packed top-down BGRA pixel buffer for this blit.
        unsafe {
            SetStretchBltMode(dc, HALFTONE);
            StretchDIBits(
                dc,
                area.left + (width - w) / 2,
                area.top + (height - h) / 2,
                w,
                h,
                0,
                0,
                self.width,
                self.height,
                self.pixels.as_ptr().cast(),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
        }
    }
}

pub fn error_dialog(error: &str) {
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            wide(error).as_ptr(),
            w!("TrimVid"),
            MB_OK | MB_ICONERROR,
        );
    }
}

pub fn last_error() -> io::Error {
    io::Error::last_os_error()
}
