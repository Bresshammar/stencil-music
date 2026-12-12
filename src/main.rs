//! Win32 window for stencil-music. The score is an 80-column view in 32-bit color.
//!
//! Win32 dialogs pump messages. The UI state is a thread-local RefCell, and
//! that borrow is dropped before a dialog, a message box, or the status bar
//! is created.

#![windows_subsystem = "windows"]

use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;

use stencil_music::player::WM_MIDI_STATUS;
use stencil_music::wide::{message_box, wide_nul, wide_raw};
use stencil_music::Player;

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, SetLastError, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, FALSE, HANDLE, HWND, LPARAM,
    POINT, RECT, SIZE, TRUE, WPARAM,
};
use windows_sys::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_COLOR_DEFAULT,
    DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMSBT_MAINWINDOW,
    DWMSBT_NONE, DWMWCP_ROUND,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateFontIndirectW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint,
    ExtTextOutW, FillRect, GetDC, GetStockObject, GetSysColor, GetTextExtentPoint32W, GetTextMetricsW,
    InvalidateRect, ReleaseDC, RoundRect, ScreenToClient, SelectObject, SetBkColor, SetBkMode, SetTextColor,
    UpdateWindow, ANTIALIASED_QUALITY,
    BLACK_BRUSH, CLEARTYPE_QUALITY, COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_WINDOW,
    COLOR_WINDOWTEXT, DEFAULT_CHARSET, DEFAULT_QUALITY, DT_CENTER, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE,
    DT_VCENTER, ETO_CLIPPED, ETO_OPAQUE, FF_MODERN, FIXED_PITCH, FW_NORMAL, LOGFONTW, NULL_PEN, OPAQUE, PAINTSTRUCT,
    PS_SOLID, TEXTMETRICW, TRANSPARENT,
};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, CreateMutexW, GetCurrentThreadId, GetStartupInfoW, Sleep, STARTUPINFOW,
    STARTF_USESHOWWINDOW,
};
use windows_sys::Win32::UI::Accessibility::{HIGHCONTRASTW, HCF_HIGHCONTRASTON};
use windows_sys::Win32::UI::Controls::{
    InitCommonControlsEx, SetScrollInfo, SetScrollPos, SetWindowTheme, ICC_BAR_CLASSES, INITCOMMONCONTROLSEX,
    MARGINS, WM_MOUSELEAVE,
};
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OPENFILENAMEW, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY,
    OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TRACKMOUSEEVENT, TME_LEAVE, VK_ADD, VK_F8, VK_F9, VK_OEM_MINUS,
    VK_OEM_PLUS, VK_SUBTRACT,
};
use windows_sys::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, BringWindowToTop, CheckMenuItem, CreateAcceleratorTableW, CreatePopupMenu,
    CreateWindowExW, DefWindowProcW, DeleteMenu, DestroyAcceleratorTable, DispatchMessageW, EnableMenuItem,
    FindWindowW, GetClientRect, GetCursorPos, GetForegroundWindow, GetMenuItemCount, GetMessageW, GetScrollInfo,
    GetScrollPos, GetSystemMetrics, GetWindowThreadProcessId, HICON, IMAGE_ICON, IsIconic, LoadCursorW, LoadImageW,
    MoveWindow,
    PostMessageW, PostQuitMessage, RegisterClassExW, SendMessageW, SetCursor, SetForegroundWindow, SetWindowPos,
    ShowWindow,
    SystemParametersInfoW, TrackPopupMenu, TranslateAcceleratorW, TranslateMessage, ACCEL, CS_HREDRAW, CS_VREDRAW,
    CW_USEDEFAULT, FCONTROL, FVIRTKEY, HMENU, HTCLIENT, IDC_ARROW, IDC_HAND, IDC_WAIT, MB_ICONERROR,
    SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON,
    MB_ICONINFORMATION, MB_OK, MF_BYCOMMAND, MF_BYPOSITION, MF_CHECKED, MF_ENABLED, MF_GRAYED, MF_POPUP,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, SB_BOTTOM, SB_HORZ, SB_LINEDOWN, SB_LINEUP, SB_PAGEDOWN,
    SB_PAGEUP, SB_THUMBPOSITION, SB_THUMBTRACK, SB_TOP, SB_VERT, SCROLLINFO, SIF_ALL,
    SIF_PAGE, SIF_RANGE, SPI_GETHIGHCONTRAST, SW_RESTORE, SW_SHOW, SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, TPM_LEFTALIGN, TPM_TOPALIGN, WINDOW_EX_STYLE,
    WM_CLOSE, WM_COMMAND, WM_COPYDATA, WM_CREATE, WM_DESTROY, WM_DROPFILES, WM_ERASEBKGND, WM_HSCROLL,
    WM_INITMENUPOPUP,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR, WM_SETTINGCHANGE, WM_SIZE,
    WM_THEMECHANGED, WM_VSCROLL,
    WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_HSCROLL, WS_OVERLAPPEDWINDOW, WS_VISIBLE, WS_VSCROLL,
};

const ID_SCORE: u32 = 1;
/// `WM_COPYDATA.dwData` for a UTF-16 MIDI path sent by a second launch.
const OPEN_SONG_COPY: usize = 0x5354_4D49;
const IDM_OPEN: u16 = 100;
const IDM_SAVE_MIDI: u16 = 101;
const IDM_SAVE_SCORE: u16 = 102;
const IDM_EXIT: u16 = 103;
const IDM_PLAY: u16 = 110;
const IDM_PAUSE: u16 = 111;
const IDM_STOP: u16 = 112;
const IDM_LOOP: u16 = 113;
const IDM_SLOWER: u16 = 114;
const IDM_FASTER: u16 = 115;
const IDM_NORMAL: u16 = 116;
const IDM_RENDER: u16 = 117;
const IDM_ABOUT: u16 = 120;
const IDM_DEV_BASE: u32 = 400;
const IDM_DEV_LAST: u32 = 431;
const IDM_BANK_GU: u32 = 450;
const IDM_BANK_R3: u32 = 451;

const ABOUT: &str = "\
stencil-music\r\n\
Plays Standard MIDI Files, format 0 and 1.\r\n\
Format 2 is not supported. Opening a file starts playback.\r\n\
The score is an 80-column picture: header, channel lanes,\r\n\
and a piano roll. Each MIDI channel has its own 32-bit color.\r\n\
Redraw score builds that picture again.\r\n\
Play, pause, stop, and loop do not change the notes.\r\n\
GeneralUser GS is the default sound bank. FluidR3 GM is the other bank.\r\n\
On a Roland GS arrangement, FluidR3 often sounds different rather than clearer.\r\n\
Output device can pick a MIDI port instead of the SoundFont.\r\n\
Save writes one format 0 track. The notes and time signature stay. Tempo follows the current speed.\r\n\
System exclusive messages are left out.\r\n\
Save score writes UTF-8 ANSI with 24-bit color.\r\n\
BSD 3-Clause. Copyright (c) 2026 stencil.";

const BAR_H: i32 = 48;
const DIALOG_CHARS: usize = 32 * 1024;
const STATUS_H: i32 = 32;
const PAGE_MARGIN: i32 = 16;
const BUTTON_H: i32 = 32;
const BUTTON_Y: i32 = 8;
const IDM_MORE: u16 = 199;

const ICON_OPEN: u16 = 0xE8E5;
const ICON_SAVE: u16 = 0xE74E;
const ICON_PLAY: u16 = 0xE768;
const ICON_PAUSE: u16 = 0xE769;
const ICON_STOP: u16 = 0xE71A;
const ICON_LOOP: u16 = 0xE8EE;
const ICON_SLOWER: u16 = 0xE76B;
const ICON_FASTER: u16 = 0xE76C;
const ICON_MORE: u16 = 0xE712;

struct Ui {
    inst: isize,
    main: isize,
    score_hwnd: isize,
    menu: isize,
    device_menu: isize,
    bank_menu: isize,
    font: isize,
    ui_font: isize,
    icon_font: isize,
    theme: Theme,
    hot: u16,
    down: u16,
    screen: Option<stencil_music::Screen>,
    cell_w: i32,
    cell_h: i32,
}

thread_local! {
    static UI: RefCell<Ui> = RefCell::new(Ui {
        inst: 0,
        main: 0,
        score_hwnd: 0,
        menu: 0,
        device_menu: 0,
        bank_menu: 0,
        font: 0,
        ui_font: 0,
        icon_font: 0,
        theme: Theme {
            dark: false,
            high_contrast: false,
            text: rgb(27, 27, 27),
            secondary: rgb(95, 95, 95),
            disabled: rgb(160, 160, 160),
            hover: rgb(229, 229, 229),
            pressed: rgb(210, 210, 210),
            accent: rgb(0, 120, 212),
            on_accent: rgb(255, 255, 255),
            base: rgb(243, 243, 243),
            card: rgb(255, 255, 255),
            stroke: rgb(229, 229, 229),
        },
        hot: 0,
        down: 0,
        screen: None,
        cell_w: 10,
        cell_h: 16,
    });
}

#[derive(Clone, Copy)]
struct Theme {
    dark: bool,
    high_contrast: bool,
    text: u32,
    secondary: u32,
    disabled: u32,
    hover: u32,
    pressed: u32,
    accent: u32,
    on_accent: u32,
    base: u32,
    card: u32,
    stroke: u32,
}

fn load_app_icon(inst: isize, cx: i32, cy: i32) -> HICON {
    // Resource 1 is assets/stencil-music.ico.
    unsafe { LoadImageW(inst as _, 1usize as *const u16, IMAGE_ICON, cx, cy, 0) as HICON }
}

fn main() {
    let launch = std::env::args_os().nth(1);
    let launch_song = launch.as_ref().filter(|path| Player::is_midi_path(path));
    let instance = match acquire_instance(launch_song.map(|path| path.as_os_str())) {
        Some(handle) => handle,
        None => return,
    };
    let ole = unsafe { OleInitialize(std::ptr::null()) };
    let ole_ok = ole >= 0;
    let inst = unsafe { GetModuleHandleW(std::ptr::null()) } as isize;
    UI.with(|ui| ui.borrow_mut().inst = inst);

    let mut lf: LOGFONTW = unsafe { std::mem::zeroed() };
    copy_face(&mut lf, "Lucida Console");
    lf.lfHeight = -16;
    lf.lfWeight = FW_NORMAL as i32;
    lf.lfCharSet = DEFAULT_CHARSET;
    lf.lfQuality = DEFAULT_QUALITY;
    lf.lfPitchAndFamily = FIXED_PITCH | FF_MODERN;
    let font = unsafe { CreateFontIndirectW(&lf) } as isize;
    let (cell_w, cell_h) = score_cell_size(font);
    let ui_font = make_ui_font("Segoe UI Variable Text", -14, CLEARTYPE_QUALITY);
    let icon_font = make_ui_font("Segoe Fluent Icons", -16, ANTIALIASED_QUALITY);
    UI.with(|ui| {
        let mut ui = ui.borrow_mut();
        ui.font = font;
        ui.ui_font = ui_font;
        ui.icon_font = icon_font;
        ui.cell_w = cell_w;
        ui.cell_h = cell_h;
    });

    let class_score = wide_nul("STENCIL_MUSIC_SCORE");
    let class_main = wide_nul("STENCIL_MUSIC");
    let title = wide_nul("stencil-music");
    let cursor = unsafe { LoadCursorW(std::ptr::null_mut(), IDC_ARROW) };
    let brush = unsafe { GetStockObject(BLACK_BRUSH) };

    let mut wc: WNDCLASSEXW = unsafe { std::mem::zeroed() };
    wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
    wc.lpfnWndProc = Some(score_proc);
    wc.hInstance = inst as _;
    wc.hCursor = cursor;
    wc.hbrBackground = brush as _;
    wc.lpszClassName = class_score.as_ptr();
    unsafe { RegisterClassExW(&wc) };

    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = Some(main_proc);
    wc.hbrBackground = std::ptr::null_mut();
    wc.lpszClassName = class_main.as_ptr();
    wc.hIcon = load_app_icon(
        inst,
        unsafe { GetSystemMetrics(SM_CXICON) },
        unsafe { GetSystemMetrics(SM_CYICON) },
    );
    wc.hIconSm = load_app_icon(
        inst,
        unsafe { GetSystemMetrics(SM_CXSMICON) },
        unsafe { GetSystemMetrics(SM_CYSMICON) },
    );
    unsafe { RegisterClassExW(&wc) };

    make_menu();
    let hwnd = unsafe {
        CreateWindowExW(
            0 as WINDOW_EX_STYLE,
            class_main.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            900,
            640,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            inst as _,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        unsafe { CloseHandle(instance) };
        if ole_ok {
            unsafe { OleUninitialize() };
        }
        return;
    }
    UI.with(|ui| ui.borrow_mut().main = hwnd as isize);

    let show = startup_show();
    unsafe {
        ShowWindow(hwnd, show);
        UpdateWindow(hwnd);
    }

    if let Some(path) = launch_song {
        open_song(PathBuf::from(path.as_os_str()));
    }

    let accels = [
        ACCEL { fVirt: FCONTROL | FVIRTKEY, key: b'O' as u16, cmd: IDM_OPEN },
        ACCEL { fVirt: FVIRTKEY, key: VK_F8, cmd: IDM_PLAY },
        ACCEL { fVirt: FVIRTKEY, key: VK_F9, cmd: IDM_PAUSE },
        ACCEL { fVirt: FCONTROL | FVIRTKEY, key: VK_OEM_MINUS, cmd: IDM_SLOWER },
        ACCEL { fVirt: FCONTROL | FVIRTKEY, key: VK_OEM_PLUS, cmd: IDM_FASTER },
        ACCEL { fVirt: FCONTROL | FVIRTKEY, key: VK_SUBTRACT, cmd: IDM_SLOWER },
        ACCEL { fVirt: FCONTROL | FVIRTKEY, key: VK_ADD, cmd: IDM_FASTER },
        ACCEL { fVirt: FCONTROL | FVIRTKEY, key: b'0' as u16, cmd: IDM_NORMAL },
    ];
    let accel = unsafe { CreateAcceleratorTableW(accels.as_ptr(), accels.len() as i32) };
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    // -1 is an error. Treating it as a message spins this thread forever.
    while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
        let translated = !accel.is_null() && unsafe { TranslateAcceleratorW(hwnd, accel, &msg) } != 0;
        if !translated {
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
    if !accel.is_null() {
        unsafe { DestroyAcceleratorTable(accel) };
    }
    if ole_ok {
        unsafe { OleUninitialize() };
    }
    unsafe { CloseHandle(instance) };
}

/// Keeps one stencil-music process in this session. The creator holds the
/// mutex until it exits. A second launch restores that window. A MIDI path
/// on that launch is sent to the running window, which opens it and plays it.
fn acquire_instance(song: Option<&OsStr>) -> Option<HANDLE> {
    let name = wide_nul("Local\\stencil-music");
    unsafe { SetLastError(0) };
    let mutex = unsafe { CreateMutexW(std::ptr::null(), FALSE, name.as_ptr()) };
    if mutex.is_null() {
        message_box(0, "Could not create the single-instance lock.", MB_OK | MB_ICONERROR);
        return None;
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe { CloseHandle(mutex) };
        activate_existing(song);
        return None;
    }
    Some(mutex)
}

fn activate_existing(song: Option<&OsStr>) {
    let class = wide_nul("STENCIL_MUSIC");
    let mut existing = std::ptr::null_mut();
    for _ in 0..20 {
        existing = unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) };
        if !existing.is_null() {
            break;
        }
        unsafe { Sleep(50) };
    }
    if existing.is_null() {
        return;
    }
    unsafe {
        if IsIconic(existing) != 0 {
            ShowWindow(existing, SW_RESTORE);
        }
        let fore = GetForegroundWindow();
        let fore_thread = GetWindowThreadProcessId(fore, std::ptr::null_mut());
        let this_thread = GetCurrentThreadId();
        let attached = fore_thread != 0
            && fore_thread != this_thread
            && AttachThreadInput(fore_thread, this_thread, TRUE) != 0;
        BringWindowToTop(existing);
        SetForegroundWindow(existing);
        if attached {
            AttachThreadInput(fore_thread, this_thread, FALSE);
        }
    }
    let Some(path) = song else {
        return;
    };
    if send_open_song(existing, path) {
        return;
    }
    let units = path.encode_wide().count();
    if units == 0 || units >= DIALOG_CHARS {
        message_box(0, "That file path is too long.", MB_ICONINFORMATION);
    } else {
        message_box(
            0,
            "stencil-music is already open in an older copy. Close it, then open the file again.",
            MB_ICONINFORMATION,
        );
    }
}

fn send_open_song(hwnd: HWND, path: &OsStr) -> bool {
    let mut wide: Vec<u16> = path.encode_wide().collect();
    if wide.is_empty() || wide.len() >= DIALOG_CHARS || wide.contains(&0) {
        return false;
    }
    wide.push(0);
    let cds = COPYDATASTRUCT {
        dwData: OPEN_SONG_COPY,
        cbData: (wide.len() * 2) as u32,
        lpData: wide.as_mut_ptr().cast(),
    };
    // The path bytes stay valid until SendMessage returns.
    unsafe { SendMessageW(hwnd, WM_COPYDATA, 0, &cds as *const COPYDATASTRUCT as LPARAM) != 0 }
}

fn copy_is_open_song(lp: LPARAM) -> bool {
    if lp == 0 {
        return false;
    }
    let cds = unsafe { &*(lp as *const COPYDATASTRUCT) };
    cds.dwData == OPEN_SONG_COPY
}

fn song_from_copydata(lp: LPARAM) -> Option<PathBuf> {
    if !copy_is_open_song(lp) {
        return None;
    }
    let cds = unsafe { &*(lp as *const COPYDATASTRUCT) };
    if cds.lpData.is_null() || cds.cbData == 0 {
        return None;
    }
    let bytes = cds.cbData as usize;
    if bytes % 2 != 0 || bytes / 2 > DIALOG_CHARS {
        return None;
    }
    let wide = unsafe { std::slice::from_raw_parts(cds.lpData as *const u16, bytes / 2) };
    path_from_open_song(wide)
}

fn path_from_open_song(wide: &[u16]) -> Option<PathBuf> {
    if wide.is_empty() || wide.len() > DIALOG_CHARS {
        return None;
    }
    let path = wide_path(wide);
    if Player::is_midi_path(path.as_os_str()) {
        Some(path)
    } else {
        None
    }
}

fn startup_show() -> i32 {
    let mut info: STARTUPINFOW = unsafe { std::mem::zeroed() };
    info.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    unsafe { GetStartupInfoW(&mut info) };
    if info.dwFlags & STARTF_USESHOWWINDOW != 0 {
        info.wShowWindow as i32
    } else {
        SW_SHOW
    }
}

unsafe extern "system" fn main_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    // A panic must not unwind into Win32. WM_DESTROY still has to end the loop,
    // or this process keeps the single-instance mutex with no window.
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { main_proc_inner(hwnd, msg, wp, lp) })) {
        Ok(value) => value,
        Err(_) => {
            if msg == WM_DESTROY {
                PostQuitMessage(0);
            }
            0
        }
    }
}

unsafe fn main_proc_inner(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    match msg {
        WM_CREATE => {
            let inst = UI.with(|ui| ui.borrow().inst);
            let empty = wide_nul("");
            let class_score = wide_nul("STENCIL_MUSIC_SCORE");
            let mut icc: INITCOMMONCONTROLSEX = std::mem::zeroed();
            icc.dwSize = std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32;
            icc.dwICC = ICC_BAR_CLASSES;
            InitCommonControlsEx(&icc);
            apply_chrome(hwnd);
            let score = CreateWindowExW(
                0,
                class_score.as_ptr(),
                empty.as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_HSCROLL | WS_VSCROLL,
                0,
                0,
                0,
                0,
                hwnd,
                ID_SCORE as HMENU,
                inst as _,
                std::ptr::null(),
            );
            UI.with(|ui| {
                let mut ui = ui.borrow_mut();
                ui.main = hwnd as isize;
                ui.score_hwnd = score as isize;
            });
            DragAcceptFiles(hwnd, TRUE);
            theme_scrollbars(score);
            layout();
            update_status();
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            // EndPaint on unwind. Skipping it leaves the update region dirty
            // and GetMessage keeps delivering WM_PAINT.
            let _paint = EndPaintGuard { hwnd, ps: &ps };
            paint_frame(hwnd, hdc);
            0
        }
        WM_SIZE => {
            layout();
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = lp_xy(lp);
            bar_hover(hwnd, x, y);
            0
        }
        WM_MOUSELEAVE => {
            bar_hover(hwnd, -1, -1);
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lp_xy(lp);
            bar_down(hwnd, x, y);
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = lp_xy(lp);
            bar_up(hwnd, x, y);
            0
        }
        WM_SETCURSOR => {
            if (lp as u32 & 0xFFFF) == HTCLIENT && cursor_on_button(hwnd) {
                SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_HAND));
                return TRUE as isize;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_SETTINGCHANGE => {
            apply_chrome(hwnd);
            InvalidateRect(hwnd, std::ptr::null(), FALSE);
            let score = UI.with(|ui| ui.borrow().score_hwnd);
            if score != 0 {
                theme_scrollbars(score as HWND);
                InvalidateRect(score as HWND, std::ptr::null(), FALSE);
            }
            0
        }
        WM_COMMAND => {
            on_command((wp & 0xFFFF) as u16);
            invalidate_bar(hwnd);
            0
        }
        WM_COPYDATA => {
            if !copy_is_open_song(lp) {
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            if let Some(path) = song_from_copydata(lp) {
                open_song(path);
            }
            TRUE as isize
        }
        WM_MIDI_STATUS => {
            update_status();
            0
        }
        WM_INITMENUPOPUP => {
            let menu = wp as isize;
            let (device, bank) = UI.with(|ui| {
                let ui = ui.borrow();
                (ui.device_menu, ui.bank_menu)
            });
            if menu == device {
                rebuild_device_menu();
            } else if menu == bank {
                update_bank_menu();
            } else {
                update_menus();
            }
            0
        }
        WM_DROPFILES => {
            let drop = wp as HDROP;
            let n = DragQueryFileW(drop, 0, std::ptr::null_mut(), 0);
            if n == 0 || n == u32::MAX || n > DIALOG_CHARS as u32 {
                DragFinish(drop);
                if n > DIALOG_CHARS as u32 && n != u32::MAX {
                    message_box(hwnd as isize, "That file path is too long.", MB_ICONINFORMATION);
                }
                return 0;
            }
            let mut path = vec![0u16; n as usize + 1];
            let copied = DragQueryFileW(drop, 0, path.as_mut_ptr(), path.len() as u32);
            DragFinish(drop);
            if copied > 0 {
                let file = wide_path(&path);
                if Player::is_midi_path(file.as_os_str()) {
                    open_song(file);
                } else {
                    message_box(hwnd as isize, "Drop a .mid or .midi file.", MB_ICONINFORMATION);
                }
            }
            0
        }
        WM_DESTROY => {
            let (font, ui_font, icon_font) = UI.with(|ui| {
                let mut ui = ui.borrow_mut();
                ui.screen = None;
                let fonts = (ui.font, ui.ui_font, ui.icon_font);
                ui.font = 0;
                ui.ui_font = 0;
                ui.icon_font = 0;
                fonts
            });
            for font in [font, ui_font, icon_font] {
                if font != 0 {
                    DeleteObject(font as _);
                }
            }
            Player::shutdown();
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe extern "system" fn score_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { score_proc_inner(hwnd, msg, wp, lp) })) {
        Ok(value) => value,
        Err(_) => 0,
    }
}

unsafe fn score_proc_inner(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    match msg {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let _paint = EndPaintGuard { hwnd, ps: &ps };
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            paint_score(hdc, rc, ps.rcPaint);
            0
        }
        WM_ERASEBKGND => 1,
        WM_HSCROLL => {
            scroll_score(SB_HORZ, (wp & 0xFFFF) as i32, ((wp >> 16) & 0xFFFF) as i32);
            0
        }
        WM_VSCROLL => {
            scroll_score(SB_VERT, (wp & 0xFFFF) as i32, ((wp >> 16) & 0xFFFF) as i32);
            0
        }
        WM_SIZE => {
            update_scroll();
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

struct GlyphRun {
    row: u32,
    col: u32,
    fg: u32,
    bg: u32,
    start: usize,
    len: u32,
}

fn paint_score(hdc: windows_sys::Win32::Graphics::Gdi::HDC, client: RECT, dirty: RECT) {
    let empty = UI.with(|ui| ui.borrow().screen.is_none());
    if empty {
        paint_empty_score(hdc, client);
        return;
    }
    let left = dirty.left.max(client.left);
    let top = dirty.top.max(client.top);
    let right = dirty.right.min(client.right);
    let bottom = dirty.bottom.min(client.bottom);
    if right <= left || bottom <= top {
        return;
    }
    let clip = RECT { left, top, right, bottom };
    let (x0, y0) = UI.with(|ui| {
        let ui = ui.borrow();
        let hwnd = ui.score_hwnd as HWND;
        let x0 = if hwnd.is_null() { 0 } else { unsafe { GetScrollPos(hwnd, SB_HORZ) } };
        let y0 = if hwnd.is_null() { 0 } else { unsafe { GetScrollPos(hwnd, SB_VERT) } };
        (x0, y0)
    });
    let black = unsafe { CreateSolidBrush(rgb(0, 0, 0)) };
    unsafe {
        FillRect(hdc, &clip, black);
        DeleteObject(black as _);
    }
    let draw = UI.with(|ui| {
        let ui = ui.borrow();
        let Some(screen) = ui.screen.as_ref() else { return None };
        if ui.font == 0 || ui.cell_w <= 0 || ui.cell_h <= 0 {
            return None;
        }
        let row0 = ((y0 + top) / ui.cell_h).max(0) as u32;
        let mut row1 = ((y0 + bottom) / ui.cell_h + 1).max(0) as u32;
        let col0 = ((x0 + left) / ui.cell_w).max(0) as u32;
        let mut col1 = ((x0 + right) / ui.cell_w + 1).max(0) as u32;
        if row1 > screen.height {
            row1 = screen.height;
        }
        if col1 > screen.width {
            col1 = screen.width;
        }
        let mut glyphs = Vec::new();
        let mut runs = Vec::new();
        let mut run: Option<GlyphRun> = None;
        for row in row0..row1 {
            for col in col0..col1 {
                let Some(i) = (row as usize)
                    .checked_mul(screen.width as usize)
                    .and_then(|n| n.checked_add(col as usize))
                else {
                    continue;
                };
                let Some(cell) = screen.cells.get(i) else { continue };
                let mut ch = cell.ch;
                if (ch as u32) < 32 {
                    ch = ' ';
                }
                let mut unit = [0u16; 2];
                let encoded = ch.encode_utf16(&mut unit);
                let glyph = if encoded.len() == 1 { encoded[0] } else { b'?' as u16 };
                let extend = run.as_ref().is_some_and(|run| {
                    run.len < 80
                        && run.row == row
                        && run.col + run.len == col
                        && run.fg == cell.fg
                        && run.bg == cell.bg
                });
                if !extend {
                    if let Some(done) = run.take() {
                        runs.push(done);
                    }
                    run = Some(GlyphRun {
                        row,
                        col,
                        fg: cell.fg,
                        bg: cell.bg,
                        start: glyphs.len(),
                        len: 0,
                    });
                }
                glyphs.push(glyph);
                if let Some(run) = run.as_mut() {
                    run.len += 1;
                }
            }
            if let Some(done) = run.take() {
                runs.push(done);
            }
        }
        Some((ui.font, ui.cell_w, ui.cell_h, glyphs, runs))
    });
    let Some((font, cell_w, cell_h, glyphs, runs)) = draw else { return };
    let old = unsafe { SelectObject(hdc, font as _) };
    unsafe { SetBkMode(hdc, OPAQUE as i32) };
    let dx = [cell_w; 80];
    for run in runs {
        let Some(text) = glyphs.get(run.start..run.start + run.len as usize) else { continue };
        if text.is_empty() {
            continue;
        }
        let mut box_ = RECT {
            left: run.col as i32 * cell_w - x0,
            top: run.row as i32 * cell_h - y0,
            right: 0,
            bottom: 0,
        };
        box_.right = box_.left + cell_w * text.len() as i32;
        box_.bottom = box_.top + cell_h;
        unsafe {
            SetTextColor(hdc, run.fg);
            SetBkColor(hdc, run.bg);
            ExtTextOutW(
                hdc,
                box_.left,
                box_.top,
                ETO_OPAQUE | ETO_CLIPPED,
                &box_,
                text.as_ptr(),
                text.len() as u32,
                dx.as_ptr(),
            );
        }
    }
    unsafe { SelectObject(hdc, old) };
}

fn scroll_score(bar: i32, code: i32, pos: i32) {
    let (hwnd, cell_w, cell_h) = UI.with(|ui| {
        let ui = ui.borrow();
        (ui.score_hwnd, ui.cell_w, ui.cell_h)
    });
    if hwnd == 0 {
        return;
    }
    let mut si: SCROLLINFO = unsafe { std::mem::zeroed() };
    si.cbSize = std::mem::size_of::<SCROLLINFO>() as u32;
    si.fMask = SIF_ALL;
    unsafe { GetScrollInfo(hwnd as HWND, bar, &mut si) };
    let cur = si.nPos;
    let page = si.nPage as i32;
    let mut max = si.nMax - page + 1;
    if max < 0 {
        max = 0;
    }
    let mut next = match code {
        x if x == SB_LINEUP => cur - if bar == SB_HORZ { cell_w } else { cell_h },
        x if x == SB_LINEDOWN => cur + if bar == SB_HORZ { cell_w } else { cell_h },
        x if x == SB_PAGEUP => cur - page,
        x if x == SB_PAGEDOWN => cur + page,
        x if x == SB_THUMBTRACK || x == SB_THUMBPOSITION => pos,
        x if x == SB_TOP => 0,
        x if x == SB_BOTTOM => max,
        _ => cur,
    };
    if next < 0 {
        next = 0;
    }
    if next > max {
        next = max;
    }
    if next != cur {
        unsafe {
            SetScrollPos(hwnd as HWND, bar, next, TRUE);
            InvalidateRect(hwnd as HWND, std::ptr::null(), FALSE);
        }
    }
}

fn update_scroll() {
    let (hwnd, doc_w, doc_h) = UI.with(|ui| {
        let ui = ui.borrow();
        let (doc_w, doc_h) = if let Some(screen) = &ui.screen {
            (screen.width as i32 * ui.cell_w, screen.height as i32 * ui.cell_h)
        } else {
            (0, 0)
        };
        (ui.score_hwnd, doc_w, doc_h)
    });
    if hwnd == 0 {
        return;
    }
    let mut rc: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(hwnd as HWND, &mut rc) };
    let view_w = rc.right;
    let view_h = rc.bottom;
    let doc_w = if doc_w > 0 { doc_w } else { view_w };
    let doc_h = if doc_h > 0 { doc_h } else { view_h };
    let mut si: SCROLLINFO = unsafe { std::mem::zeroed() };
    si.cbSize = std::mem::size_of::<SCROLLINFO>() as u32;
    si.fMask = SIF_RANGE | SIF_PAGE;
    si.nMin = 0;
    si.nMax = if doc_w > 0 { doc_w - 1 } else { 0 };
    si.nPage = if view_w > 0 { view_w as u32 } else { 1 };
    unsafe { SetScrollInfo(hwnd as HWND, SB_HORZ, &si, TRUE) };
    si.nMax = if doc_h > 0 { doc_h - 1 } else { 0 };
    si.nPage = if view_h > 0 { view_h as u32 } else { 1 };
    unsafe { SetScrollInfo(hwnd as HWND, SB_VERT, &si, TRUE) };
}

fn reset_scroll() {
    let hwnd = UI.with(|ui| ui.borrow().score_hwnd);
    if hwnd == 0 {
        return;
    }
    unsafe {
        SetScrollPos(hwnd as HWND, SB_HORZ, 0, FALSE);
        SetScrollPos(hwnd as HWND, SB_VERT, 0, FALSE);
    }
}

#[derive(Clone, Copy)]
struct BarButton {
    id: u16,
    icon: u16,
    label: &'static str,
}

struct Hit {
    id: u16,
    rc: RECT,
}

fn bar_buttons() -> &'static [BarButton] {
    &[
        BarButton { id: IDM_OPEN, icon: ICON_OPEN, label: "Open" },
        BarButton { id: IDM_SAVE_MIDI, icon: ICON_SAVE, label: "Save" },
        BarButton { id: 0, icon: 0, label: "" },
        BarButton { id: IDM_PLAY, icon: ICON_PLAY, label: "Play" },
        BarButton { id: IDM_PAUSE, icon: ICON_PAUSE, label: "Pause" },
        BarButton { id: IDM_STOP, icon: ICON_STOP, label: "Stop" },
        BarButton { id: IDM_LOOP, icon: ICON_LOOP, label: "Loop" },
        BarButton { id: 0, icon: 0, label: "" },
        BarButton { id: IDM_SLOWER, icon: ICON_SLOWER, label: "" },
        BarButton { id: IDM_NORMAL, icon: 0, label: "" },
        BarButton { id: IDM_FASTER, icon: ICON_FASTER, label: "" },
    ]
}

fn command_enabled(id: u16) -> bool {
    let song = Player::has_song();
    let playing = Player::is_playing();
    match id {
        IDM_SAVE_MIDI | IDM_PLAY | IDM_SLOWER | IDM_FASTER | IDM_NORMAL => song,
        IDM_PAUSE => playing,
        IDM_STOP => playing || Player::is_paused(),
        _ => true,
    }
}

fn button_label(id: u16, label: &str) -> String {
    if id == IDM_NORMAL {
        format!("{}%", Player::get_speed())
    } else {
        label.to_string()
    }
}

fn copy_face(lf: &mut LOGFONTW, face: &str) {
    let wide = wide_nul(face);
    let room = lf.lfFaceName.len();
    let n = wide.len().min(room.saturating_sub(1));
    lf.lfFaceName[..n].copy_from_slice(&wide[..n]);
    lf.lfFaceName[n] = 0;
}

fn make_ui_font(face: &str, height: i32, quality: u8) -> isize {
    let mut lf: LOGFONTW = unsafe { std::mem::zeroed() };
    copy_face(&mut lf, face);
    lf.lfHeight = height;
    lf.lfWeight = FW_NORMAL as i32;
    lf.lfCharSet = DEFAULT_CHARSET;
    lf.lfQuality = quality;
    unsafe { CreateFontIndirectW(&lf) as isize }
}

fn score_cell_size(font: isize) -> (i32, i32) {
    if font == 0 {
        return (10, 16);
    }
    unsafe {
        let hdc = GetDC(std::ptr::null_mut());
        if hdc.is_null() {
            return (10, 16);
        }
        let old = SelectObject(hdc, font as _);
        let mut tm: TEXTMETRICW = std::mem::zeroed();
        let ok = GetTextMetricsW(hdc, &mut tm);
        SelectObject(hdc, old);
        ReleaseDC(std::ptr::null_mut(), hdc);
        if ok == 0 || tm.tmAveCharWidth <= 0 || tm.tmHeight <= 0 {
            (10, 16)
        } else {
            (tm.tmAveCharWidth, tm.tmHeight)
        }
    }
}

fn content_rects(client: RECT) -> (RECT, RECT) {
    let card = RECT {
        left: PAGE_MARGIN,
        top: BAR_H,
        right: (client.right - PAGE_MARGIN).max(PAGE_MARGIN),
        bottom: (client.bottom - STATUS_H - 8).max(BAR_H),
    };
    let score = RECT {
        left: card.left + 8,
        top: card.top + 8,
        right: (card.right - 8).max(card.left),
        bottom: (card.bottom - 8).max(card.top),
    };
    (card, score)
}

fn read_theme() -> Theme {
    let dark = reg_dword(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
        "AppsUseLightTheme",
    ) == Some(0);
    let high = high_contrast_on();
    let accent = reg_dword("Software\\Microsoft\\Windows\\DWM", "AccentColor")
        .map(|color| color & 0x00FF_FFFF)
        .unwrap_or(rgb(0, 120, 212));
    let on_accent = if luminance(accent) > 150 { rgb(0, 0, 0) } else { rgb(255, 255, 255) };
    if high {
        Theme {
            dark: false,
            high_contrast: true,
            text: unsafe { GetSysColor(COLOR_WINDOWTEXT) },
            secondary: unsafe { GetSysColor(COLOR_WINDOWTEXT) },
            disabled: unsafe { GetSysColor(COLOR_GRAYTEXT) },
            hover: unsafe { GetSysColor(COLOR_HIGHLIGHT) },
            pressed: unsafe { GetSysColor(COLOR_HIGHLIGHT) },
            accent: unsafe { GetSysColor(COLOR_HIGHLIGHT) },
            on_accent: unsafe { GetSysColor(COLOR_HIGHLIGHTTEXT) },
            base: unsafe { GetSysColor(COLOR_WINDOW) },
            card: unsafe { GetSysColor(COLOR_WINDOW) },
            stroke: unsafe { GetSysColor(COLOR_WINDOWTEXT) },
        }
    } else if dark {
        Theme {
            dark: true,
            high_contrast: false,
            text: rgb(255, 255, 255),
            secondary: rgb(200, 200, 200),
            disabled: rgb(130, 130, 130),
            hover: rgb(58, 58, 58),
            pressed: rgb(76, 76, 76),
            accent,
            on_accent,
            base: rgb(32, 32, 32),
            card: rgb(44, 44, 44),
            stroke: rgb(68, 68, 68),
        }
    } else {
        Theme {
            dark: false,
            high_contrast: false,
            text: rgb(27, 27, 27),
            secondary: rgb(95, 95, 95),
            disabled: rgb(161, 161, 161),
            hover: rgb(229, 229, 229),
            pressed: rgb(204, 204, 204),
            accent,
            on_accent,
            base: rgb(243, 243, 243),
            card: rgb(255, 255, 255),
            stroke: rgb(228, 228, 228),
        }
    }
}

fn reg_dword(subkey: &str, value: &str) -> Option<u32> {
    let subkey = wide_nul(subkey);
    let value = wide_nul(value);
    let mut data = 0u32;
    let mut size = 4u32;
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut data as *mut u32 as *mut _,
            &mut size,
        )
    };
    if err == ERROR_SUCCESS { Some(data) } else { None }
}

fn high_contrast_on() -> bool {
    let mut hc: HIGHCONTRASTW = unsafe { std::mem::zeroed() };
    hc.cbSize = std::mem::size_of::<HIGHCONTRASTW>() as u32;
    let ok = unsafe {
        SystemParametersInfoW(SPI_GETHIGHCONTRAST, hc.cbSize, &mut hc as *mut HIGHCONTRASTW as *mut _, 0)
    };
    ok != 0 && hc.dwFlags & HCF_HIGHCONTRASTON != 0
}

fn luminance(color: u32) -> u32 {
    let r = color & 0xFF;
    let g = (color >> 8) & 0xFF;
    let b = (color >> 16) & 0xFF;
    (r * 30 + g * 59 + b * 11) / 100
}

fn theme_scrollbars(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    let dark = UI.with(|ui| {
        let theme = ui.borrow().theme;
        theme.dark && !theme.high_contrast
    });
    let name = wide_nul(if dark { "DarkMode_Explorer" } else { "Explorer" });
    unsafe {
        let _ = SetWindowTheme(hwnd, name.as_ptr(), std::ptr::null());
        SendMessageW(hwnd, WM_THEMECHANGED, 0, 0);
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );
    }
}

fn apply_chrome(hwnd: HWND) {
    let theme = read_theme();
    unsafe {
        let dark: i32 = if theme.dark && !theme.high_contrast { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            &dark as *const i32 as *const _,
            4,
        );
        let round: i32 = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            &round as *const i32 as *const _,
            4,
        );
        let backdrop: i32 = if theme.high_contrast { DWMSBT_NONE } else { DWMSBT_MAINWINDOW };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE as u32,
            &backdrop as *const i32 as *const _,
            4,
        );
        let caption = if theme.high_contrast { DWMWA_COLOR_DEFAULT } else { theme.base };
        let caption_text = if theme.high_contrast { DWMWA_COLOR_DEFAULT } else { theme.text };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR as u32,
            &caption as *const u32 as *const _,
            4,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TEXT_COLOR as u32,
            &caption_text as *const u32 as *const _,
            4,
        );
        let margins = MARGINS {
            cxLeftWidth: 0,
            cxRightWidth: 0,
            cyTopHeight: 0,
            cyBottomHeight: 0,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
    }
    UI.with(|ui| ui.borrow_mut().theme = theme);
}

fn paint_frame(hwnd: HWND, hdc: windows_sys::Win32::Graphics::Gdi::HDC) {
    let (theme, ui_font, icon_font, hot, down) = UI.with(|ui| {
        let ui = ui.borrow();
        (ui.theme, ui.ui_font, ui.icon_font, ui.hot, ui.down)
    });
    let mut client: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(hwnd, &mut client) };
    let brush = unsafe { CreateSolidBrush(theme.base) };
    unsafe {
        FillRect(hdc, &client, brush);
        DeleteObject(brush as _);
    }
    let (card, _) = content_rects(client);
    stroke_round(hdc, card, theme.card, theme.stroke, 16);
    for hit in bar_layout(hwnd) {
        if hit.id == 0 {
            let brush = unsafe { CreateSolidBrush(theme.stroke) };
            unsafe {
                FillRect(hdc, &hit.rc, brush);
                DeleteObject(brush as _);
            }
            continue;
        }
        let btn = if hit.id == IDM_MORE {
            BarButton { id: IDM_MORE, icon: ICON_MORE, label: "" }
        } else {
            match bar_buttons().iter().find(|btn| btn.id == hit.id) {
                Some(btn) => *btn,
                None => continue,
            }
        };
        paint_button(hdc, hit.rc, btn, theme, ui_font, icon_font, hot, down);
    }
    paint_status(hdc, client, theme, ui_font);
}

fn paint_empty_score(hdc: windows_sys::Win32::Graphics::Gdi::HDC, rc: RECT) {
    let (theme, font) = UI.with(|ui| {
        let ui = ui.borrow();
        (ui.theme, ui.ui_font)
    });
    let brush = unsafe { CreateSolidBrush(theme.card) };
    unsafe {
        FillRect(hdc, &rc, brush);
        DeleteObject(brush as _);
    }
    if font == 0 {
        return;
    }
    let text = wide_nul("Open a MIDI file to see the score.");
    let old = unsafe { SelectObject(hdc, font as _) };
    unsafe {
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, theme.secondary);
        let mut box_ = rc;
        DrawTextW(
            hdc,
            text.as_ptr(),
            -1,
            &mut box_,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(hdc, old);
    }
}

fn paint_button(
    hdc: windows_sys::Win32::Graphics::Gdi::HDC,
    rc: RECT,
    btn: BarButton,
    theme: Theme,
    ui_font: isize,
    icon_font: isize,
    hot_id: u16,
    down_id: u16,
) {
    let enabled = command_enabled(btn.id);
    let on = btn.id == IDM_LOOP && Player::get_loop();
    let hot = hot_id == btn.id && enabled;
    let down = down_id == btn.id && enabled;
    if on {
        fill_round(hdc, rc, theme.accent, 8);
    } else if down {
        fill_round(hdc, rc, theme.pressed, 8);
    } else if hot {
        fill_round(hdc, rc, theme.hover, 8);
    }
    let color = if on || (theme.high_contrast && (hot || down)) {
        theme.on_accent
    } else if enabled {
        theme.text
    } else {
        theme.disabled
    };
    let label = button_label(btn.id, btn.label);
    let text_w = if label.is_empty() || ui_font == 0 {
        0
    } else {
        text_width(hdc, ui_font, &label)
    };
    let icon_w = if btn.icon != 0 { 16 } else { 0 };
    let gap = if icon_w > 0 && text_w > 0 { 6 } else { 0 };
    let content = icon_w + gap + text_w;
    let mut x = rc.left + ((rc.right - rc.left) - content).max(0) / 2;
    unsafe { SetBkMode(hdc, TRANSPARENT as i32) };
    unsafe { SetTextColor(hdc, color) };
    if btn.icon != 0 && icon_font != 0 {
        let glyph = [btn.icon, 0];
        let mut ir = RECT { left: x, top: rc.top, right: x + 16, bottom: rc.bottom };
        let old = unsafe { SelectObject(hdc, icon_font as _) };
        unsafe {
            DrawTextW(
                hdc,
                glyph.as_ptr(),
                -1,
                &mut ir,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            SelectObject(hdc, old);
        }
        x += 16 + gap;
    }
    if text_w > 0 {
        let wide = wide_nul(&label);
        let mut tr = RECT { left: x, top: rc.top, right: x + text_w + 4, bottom: rc.bottom };
        let old = unsafe { SelectObject(hdc, ui_font as _) };
        unsafe {
            DrawTextW(hdc, wide.as_ptr(), -1, &mut tr, DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            SelectObject(hdc, old);
        }
    }
}

fn paint_status(hdc: windows_sys::Win32::Graphics::Gdi::HDC, client: RECT, theme: Theme, ui_font: isize) {
    if ui_font == 0 {
        return;
    }
    let mut text = Player::status_text();
    if text.is_empty() {
        text.extend("No song".encode_utf16());
    }
    text.push(0);
    let mut rc = RECT {
        left: PAGE_MARGIN,
        top: (client.bottom - STATUS_H).max(0),
        right: (client.right - PAGE_MARGIN).max(PAGE_MARGIN),
        bottom: client.bottom,
    };
    let old = unsafe { SelectObject(hdc, ui_font as _) };
    unsafe {
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, theme.secondary);
        DrawTextW(
            hdc,
            text.as_ptr(),
            -1,
            &mut rc,
            DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        SelectObject(hdc, old);
    }
}

fn fill_round(hdc: windows_sys::Win32::Graphics::Gdi::HDC, rc: RECT, color: u32, radius: i32) {
    let brush = unsafe { CreateSolidBrush(color) };
    let pen = unsafe { GetStockObject(NULL_PEN) };
    unsafe {
        let old_b = SelectObject(hdc, brush as _);
        let old_p = SelectObject(hdc, pen);
        RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, radius, radius);
        SelectObject(hdc, old_p);
        SelectObject(hdc, old_b);
        DeleteObject(brush as _);
    }
}

fn stroke_round(hdc: windows_sys::Win32::Graphics::Gdi::HDC, rc: RECT, fill: u32, stroke: u32, radius: i32) {
    let brush = unsafe { CreateSolidBrush(fill) };
    let pen = unsafe { CreatePen(PS_SOLID, 1, stroke) };
    unsafe {
        let old_b = SelectObject(hdc, brush as _);
        let old_p = SelectObject(hdc, pen as _);
        RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, radius, radius);
        SelectObject(hdc, old_p);
        SelectObject(hdc, old_b);
        DeleteObject(pen as _);
        DeleteObject(brush as _);
    }
}

fn text_width(hdc: windows_sys::Win32::Graphics::Gdi::HDC, font: isize, text: &str) -> i32 {
    let wide: Vec<u16> = text.encode_utf16().collect();
    if wide.is_empty() || font == 0 {
        return 0;
    }
    let old = unsafe { SelectObject(hdc, font as _) };
    let mut size = SIZE { cx: 0, cy: 0 };
    unsafe {
        GetTextExtentPoint32W(hdc, wide.as_ptr(), wide.len() as i32, &mut size);
        SelectObject(hdc, old);
    }
    size.cx
}

fn bar_layout(hwnd: HWND) -> Vec<Hit> {
    let hdc = unsafe { GetDC(hwnd) };
    let _dc = DcGuard { hwnd, hdc };
    let ui_font = UI.with(|ui| ui.borrow().ui_font);
    let mut client: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(hwnd, &mut client) };
    let mut hits = Vec::new();
    let mut x = 12i32;
    let more_left = client.right - 12 - 32;
    for btn in bar_buttons() {
        if btn.id == 0 {
            if x + 13 > more_left - 4 {
                break;
            }
            x += 6;
            hits.push(Hit {
                id: 0,
                rc: RECT { left: x, top: 16, right: x + 1, bottom: 32 },
            });
            x += 7;
            continue;
        }
        let w = measure_button(hdc, ui_font, *btn);
        if x + w > more_left - 4 {
            break;
        }
        hits.push(Hit {
            id: btn.id,
            rc: RECT { left: x, top: BUTTON_Y, right: x + w, bottom: BUTTON_Y + BUTTON_H },
        });
        x += w + 4;
    }
    hits.push(Hit {
        id: IDM_MORE,
        rc: RECT {
            left: more_left,
            top: BUTTON_Y,
            right: client.right - 12,
            bottom: BUTTON_Y + BUTTON_H,
        },
    });
    hits
}

/// Releases a window DC if `bar_layout` unwinds while measuring buttons.
struct DcGuard {
    hwnd: HWND,
    hdc: windows_sys::Win32::Graphics::Gdi::HDC,
}

impl Drop for DcGuard {
    fn drop(&mut self) {
        if !self.hdc.is_null() {
            unsafe { ReleaseDC(self.hwnd, self.hdc) };
        }
    }
}

/// Validates the paint region even when the paint function panics.
struct EndPaintGuard {
    hwnd: HWND,
    ps: *const PAINTSTRUCT,
}

impl Drop for EndPaintGuard {
    fn drop(&mut self) {
        unsafe { EndPaint(self.hwnd, self.ps) };
    }
}

fn measure_button(hdc: windows_sys::Win32::Graphics::Gdi::HDC, ui_font: isize, btn: BarButton) -> i32 {
    let label = button_label(btn.id, btn.label);
    let text_w = if label.is_empty() { 0 } else { text_width(hdc, ui_font, &label) };
    let icon = btn.icon != 0;
    if icon && text_w > 0 {
        10 + 16 + 6 + text_w + 10
    } else if icon {
        32
    } else {
        12 + text_w + 12
    }
}

fn hit_at(hits: &[Hit], x: i32, y: i32) -> u16 {
    for hit in hits {
        if hit.id != 0 && command_enabled(hit.id) && contains(hit.rc, x, y) {
            return hit.id;
        }
    }
    0
}

fn contains(rc: RECT, x: i32, y: i32) -> bool {
    x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom
}

fn lp_xy(lp: LPARAM) -> (i32, i32) {
    let x = (lp as u32 & 0xFFFF) as i16 as i32;
    let y = ((lp as u32 >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

fn bar_hover(hwnd: HWND, x: i32, y: i32) {
    let id = if x < 0 { 0 } else { hit_at(&bar_layout(hwnd), x, y) };
    let changed = UI.with(|ui| {
        let mut ui = ui.borrow_mut();
        if ui.hot == id {
            false
        } else {
            ui.hot = id;
            true
        }
    });
    if x >= 0 {
        let mut ev = TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        unsafe { TrackMouseEvent(&mut ev) };
    }
    if changed {
        invalidate_bar(hwnd);
    }
}

fn bar_down(hwnd: HWND, x: i32, y: i32) {
    let id = hit_at(&bar_layout(hwnd), x, y);
    if id == 0 {
        return;
    }
    UI.with(|ui| ui.borrow_mut().down = id);
    unsafe { SetCapture(hwnd) };
    invalidate_bar(hwnd);
}

fn bar_up(hwnd: HWND, x: i32, y: i32) {
    let down = UI.with(|ui| {
        let mut ui = ui.borrow_mut();
        let down = ui.down;
        ui.down = 0;
        down
    });
    unsafe { ReleaseCapture() };
    invalidate_bar(hwnd);
    if down == 0 {
        return;
    }
    let id = hit_at(&bar_layout(hwnd), x, y);
    if id != down {
        return;
    }
    if id == IDM_MORE {
        show_more(hwnd);
    } else {
        unsafe { PostMessageW(hwnd, WM_COMMAND, id as WPARAM, 0) };
    }
}

fn show_more(hwnd: HWND) {
    let hits = bar_layout(hwnd);
    let rc = hits
        .iter()
        .find(|hit| hit.id == IDM_MORE)
        .map(|hit| hit.rc)
        .unwrap_or(RECT { left: 0, top: BAR_H, right: 0, bottom: BAR_H });
    let menu = UI.with(|ui| ui.borrow().menu);
    UI.with(|ui| ui.borrow_mut().down = IDM_MORE);
    invalidate_bar(hwnd);
    let mut pt = POINT { x: rc.left, y: rc.bottom };
    unsafe {
        ClientToScreen(hwnd, &mut pt);
        TrackPopupMenu(
            menu as HMENU,
            TPM_LEFTALIGN | TPM_TOPALIGN,
            pt.x,
            pt.y,
            0,
            hwnd,
            std::ptr::null(),
        );
    }
    UI.with(|ui| ui.borrow_mut().down = 0);
    invalidate_bar(hwnd);
}

fn cursor_on_button(hwnd: HWND) -> bool {
    let mut pt = POINT { x: 0, y: 0 };
    unsafe {
        GetCursorPos(&mut pt);
        ScreenToClient(hwnd, &mut pt);
    }
    hit_at(&bar_layout(hwnd), pt.x, pt.y) != 0
}

fn invalidate_bar(hwnd: HWND) {
    let mut client: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(hwnd, &mut client) };
    let rc = RECT { left: 0, top: 0, right: client.right, bottom: BAR_H };
    unsafe { InvalidateRect(hwnd, &rc, FALSE) };
}

fn invalidate_status(hwnd: HWND) {
    let mut client: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(hwnd, &mut client) };
    let rc = RECT {
        left: 0,
        top: (client.bottom - STATUS_H).max(0),
        right: client.right,
        bottom: client.bottom,
    };
    unsafe { InvalidateRect(hwnd, &rc, FALSE) };
}

fn layout() {
    let (main, score) = UI.with(|ui| {
        let ui = ui.borrow();
        (ui.main, ui.score_hwnd)
    });
    if main == 0 || score == 0 {
        return;
    }
    let mut client: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(main as HWND, &mut client) };
    let (_, score_rc) = content_rects(client);
    let w = (score_rc.right - score_rc.left).max(0);
    let h = (score_rc.bottom - score_rc.top).max(0);
    unsafe { MoveWindow(score as HWND, score_rc.left, score_rc.top, w, h, TRUE) };
}

fn update_status() {
    let main = UI.with(|ui| ui.borrow().main);
    if main == 0 {
        return;
    }
    invalidate_status(main as HWND);
    invalidate_bar(main as HWND);
}

fn rebuild_score() {
    let screen = if Player::has_song() { Player::build_score() } else { None };
    let failed = Player::has_song() && screen.is_none();
    UI.with(|ui| ui.borrow_mut().screen = screen);
    if failed {
        let owner = UI.with(|ui| ui.borrow().main);
        message_box(owner, "Could not build the MIDI score.", MB_ICONERROR);
    }
    update_scroll();
    let score = UI.with(|ui| ui.borrow().score_hwnd);
    if score != 0 {
        unsafe { InvalidateRect(score as HWND, std::ptr::null(), TRUE) };
    }
    update_status();
}

fn open_song(path: PathBuf) {
    let owner = UI.with(|ui| ui.borrow().main);
    if !Player::load_file(owner, &path) {
        return;
    }
    reset_scroll();
    rebuild_score();
    Player::play(owner);
}

fn on_command(id: u16) {
    let owner = UI.with(|ui| ui.borrow().main);
    match id {
        IDM_OPEN => {
            if let Some(path) = open_midi_dialog(owner) {
                open_song(path);
            }
        }
        IDM_SAVE_MIDI => {
            if let Some(path) = save_midi_dialog(owner) {
                Player::save_file(owner, &path);
            }
        }
        IDM_SAVE_SCORE => save_score_dialog(owner),
        IDM_EXIT => unsafe {
            PostMessageW(owner as HWND, WM_CLOSE, 0, 0);
        },
        IDM_RENDER => rebuild_score(),
        IDM_PLAY => {
            Player::play(owner);
            update_status();
        }
        IDM_PAUSE => {
            Player::pause();
            update_status();
        }
        IDM_STOP => {
            Player::stop();
            update_status();
        }
        IDM_LOOP => Player::set_loop(!Player::get_loop()),
        IDM_SLOWER => {
            Player::nudge_speed(-1);
            update_status();
        }
        IDM_FASTER => {
            Player::nudge_speed(1);
            update_status();
        }
        IDM_NORMAL => {
            Player::set_speed(100);
            update_status();
        }
        IDM_ABOUT => message_box(owner, ABOUT, MB_OK),
        other => {
            let id = other as u32;
            if id == IDM_BANK_GU || id == IDM_BANK_R3 {
                switch_bank(owner, if id == IDM_BANK_R3 { 1 } else { 0 });
            } else if (IDM_DEV_BASE..=IDM_DEV_LAST).contains(&id) && Player::select_output(owner, id - IDM_DEV_BASE) {
                update_status();
            }
        }
    }
}

fn switch_bank(owner: isize, bank: i32) {
    if bank == Player::bank_index() {
        return;
    }
    let place = if Player::output_index() == 0 { Player::playing_place() } else { None };
    if place.is_some() {
        Player::stop();
    }
    let prev = unsafe { SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_WAIT)) };
    let loaded = Player::select_bank(bank);
    unsafe { SetCursor(prev) };
    if let Err(err) = loaded {
        message_box(owner, &err, MB_ICONERROR);
    }
    if let Some(place) = place {
        Player::resume_at(owner, place);
    }
    update_status();
}

fn make_menu() {
    let more = unsafe { CreatePopupMenu() };
    let bank = unsafe { CreatePopupMenu() };
    let device = unsafe { CreatePopupMenu() };
    UI.with(|ui| {
        let mut ui = ui.borrow_mut();
        ui.menu = more as isize;
        ui.bank_menu = bank as isize;
        ui.device_menu = device as isize;
    });
    append(more, MF_STRING, IDM_OPEN as usize, "&Open MIDI...\tCtrl+O");
    append(more, MF_STRING, IDM_SAVE_MIDI as usize, "Save MIDI &as...");
    append(more, MF_STRING, IDM_SAVE_SCORE as usize, "Save &score as .ans...");
    append(more, MF_SEPARATOR, 0, "");
    append(more, MF_STRING, IDM_PLAY as usize, "&Play\tF8");
    append(more, MF_STRING, IDM_PAUSE as usize, "P&ause\tF9");
    append(more, MF_STRING, IDM_STOP as usize, "&Stop");
    append(more, MF_STRING, IDM_LOOP as usize, "&Loop");
    append(more, MF_SEPARATOR, 0, "");
    append(more, MF_STRING, IDM_SLOWER as usize, "S&lower\tCtrl+-");
    append(more, MF_STRING, IDM_FASTER as usize, "Fas&ter\tCtrl++");
    append(more, MF_STRING, IDM_NORMAL as usize, "&Normal speed\tCtrl+0");
    append(more, MF_SEPARATOR, 0, "");
    append(more, MF_STRING, IDM_RENDER as usize, "&Redraw score");
    append(bank, MF_STRING | MF_CHECKED, IDM_BANK_GU as usize, "&GeneralUser GS");
    append(bank, MF_STRING, IDM_BANK_R3 as usize, "&FluidR3 GM");
    append_popup(more, bank, "Sound &bank");
    append_popup(more, device, "&Output device");
    append(more, MF_SEPARATOR, 0, "");
    append(more, MF_STRING, IDM_ABOUT as usize, "&About stencil-music");
    append(more, MF_STRING, IDM_EXIT as usize, "E&xit");
}

fn append(menu: HMENU, flags: u32, id: usize, text: &str) {
    let text = wide_nul(text);
    unsafe { AppendMenuW(menu, flags, id, text.as_ptr()) };
}

fn append_popup(menu: HMENU, popup: HMENU, text: &str) {
    let text = wide_nul(text);
    unsafe { AppendMenuW(menu, MF_POPUP, popup as usize, text.as_ptr()) };
}

fn rebuild_device_menu() {
    let menu = UI.with(|ui| ui.borrow().device_menu) as HMENU;
    if menu.is_null() {
        return;
    }
    loop {
        let count = unsafe { GetMenuItemCount(menu) };
        if count <= 0 {
            break;
        }
        unsafe { DeleteMenu(menu, 0, MF_BYPOSITION) };
    }
    let n = Player::output_count();
    let cur = Player::output_index();
    for i in 0..n {
        if IDM_DEV_BASE + i > IDM_DEV_LAST {
            break;
        }
        let raw = Player::output_name(i);
        let raw = if raw.is_empty() { wide_raw("MIDI Output") } else { raw };
        let name = menu_text_wide(&raw);
        let mut flags = MF_STRING;
        if i == cur {
            flags |= MF_CHECKED;
        }
        unsafe { AppendMenuW(menu, flags, (IDM_DEV_BASE + i) as usize, name.as_ptr()) };
    }
}

fn update_bank_menu() {
    let menu = UI.with(|ui| ui.borrow().bank_menu) as HMENU;
    if menu.is_null() {
        return;
    }
    let cur = Player::bank_index();
    unsafe {
        CheckMenuItem(menu, IDM_BANK_GU, MF_BYCOMMAND | if cur == 0 { MF_CHECKED } else { MF_UNCHECKED });
        CheckMenuItem(menu, IDM_BANK_R3, MF_BYCOMMAND | if cur == 1 { MF_CHECKED } else { MF_UNCHECKED });
    }
}

fn update_menus() {
    let menu = UI.with(|ui| ui.borrow().menu) as HMENU;
    if menu.is_null() {
        return;
    }
    let song = Player::has_song();
    let playing = Player::is_playing();
    let active = playing || Player::is_paused();
    let has_score = UI.with(|ui| ui.borrow().screen.is_some());
    enable(menu, IDM_PLAY, song);
    enable(menu, IDM_PAUSE, playing);
    enable(menu, IDM_STOP, active);
    enable(menu, IDM_SLOWER, song);
    enable(menu, IDM_FASTER, song);
    enable(menu, IDM_NORMAL, song);
    enable(menu, IDM_SAVE_MIDI, song);
    enable(menu, IDM_SAVE_SCORE, has_score);
    enable(menu, IDM_RENDER, song);
    unsafe {
        CheckMenuItem(
            menu,
            IDM_LOOP as u32,
            MF_BYCOMMAND | if Player::get_loop() { MF_CHECKED } else { MF_UNCHECKED },
        );
    }
}

fn enable(menu: HMENU, id: u16, on: bool) {
    unsafe { EnableMenuItem(menu, id as u32, MF_BYCOMMAND | if on { MF_ENABLED } else { MF_GRAYED }) };
}

fn open_midi_dialog(owner: isize) -> Option<PathBuf> {
    let filter = wide_filter(&["MIDI Files (*.mid;*.midi)", "*.mid;*.midi", "All Files (*.*)", "*.*"]);
    let def = wide_nul("mid");
    let mut path = vec![0u16; DIALOG_CHARS];
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner as HWND;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = path.as_mut_ptr();
    ofn.nMaxFile = path.len() as u32;
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_HIDEREADONLY | OFN_PATHMUSTEXIST;
    ofn.lpstrDefExt = def.as_ptr();
    if unsafe { GetOpenFileNameW(&mut ofn) } == 0 {
        None
    } else {
        Some(wide_path(&path))
    }
}

fn save_midi_dialog(owner: isize) -> Option<PathBuf> {
    let filter = wide_filter(&["MIDI Files (*.mid;*.midi)", "*.mid;*.midi", "All Files (*.*)", "*.*"]);
    let def = wide_nul("mid");
    let mut path = vec![0u16; DIALOG_CHARS];
    let name = Player::file_name();
    if !name.is_empty() {
        copy_stem_ext(&mut path, &name, ".mid");
    }
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner as HWND;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = path.as_mut_ptr();
    ofn.nMaxFile = path.len() as u32;
    ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST;
    ofn.lpstrDefExt = def.as_ptr();
    if unsafe { GetSaveFileNameW(&mut ofn) } == 0 {
        None
    } else {
        Some(wide_path(&path))
    }
}

fn save_score_dialog(owner: isize) {
    let has = UI.with(|ui| ui.borrow().screen.is_some());
    if !has {
        return;
    }
    let filter = wide_filter(&["ANSI art (*.ans)", "*.ans", "All Files (*.*)", "*.*"]);
    let def = wide_nul("ans");
    let mut path = vec![0u16; DIALOG_CHARS];
    let name = Player::file_name();
    if !name.is_empty() {
        copy_stem_ext(&mut path, &name, ".ans");
    }
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner as HWND;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = path.as_mut_ptr();
    ofn.nMaxFile = path.len() as u32;
    ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST;
    ofn.lpstrDefExt = def.as_ptr();
    if unsafe { GetSaveFileNameW(&mut ofn) } == 0 {
        return;
    }
    let path = wide_path(&path);
    let bytes = UI.with(|ui| ui.borrow().screen.as_ref().map(|s| s.to_ansi()));
    let Some(bytes) = bytes else { return };
    if !stencil_music::player::write_replacing(&path, &bytes) {
        message_box(owner, "Could not save the score.", MB_ICONERROR);
    }
}

fn copy_stem_ext(dest: &mut [u16], name: &[u16], ext: &str) {
    let mut stem = name.to_vec();
    if let Some(dot) = stem.iter().rposition(|&c| c == b'.' as u16) {
        stem.truncate(dot);
    }
    stem.extend(ext.encode_utf16());
    let n = stem.len().min(dest.len().saturating_sub(1));
    dest[..n].copy_from_slice(&stem[..n]);
    dest[n] = 0;
}

fn wide_filter(parts: &[&str]) -> Vec<u16> {
    let mut out = Vec::new();
    for part in parts {
        out.extend(part.encode_utf16());
        out.push(0);
    }
    out.push(0);
    out
}

fn wide_path(buf: &[u16]) -> PathBuf {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    PathBuf::from(OsString::from_wide(&buf[..n]))
}

fn menu_text_wide(src: &[u16]) -> Vec<u16> {
    let mut out = Vec::new();
    for &ch in src {
        if ch == 0 {
            break;
        }
        if ch == b'&' as u16 {
            out.push(ch);
        }
        out.push(ch);
    }
    out.push(0);
    out
}

const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 8) | (b << 16)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(text: &str) -> Vec<u16> {
        OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect()
    }

    #[test]
    fn open_song_copy_accepts_mid_and_midi() {
        let mid = path_from_open_song(&wide(r"D:\MID\a.mid")).unwrap();
        assert!(mid.ends_with("a.mid"));
        let midi = path_from_open_song(&wide(r"D:\MID\a.MIDI")).unwrap();
        assert!(midi.ends_with("a.MIDI"));
    }

    #[test]
    fn open_song_copy_rejects_other_files_and_empty() {
        assert!(path_from_open_song(&wide(r"D:\MID\a.txt")).is_none());
        assert!(path_from_open_song(&[0]).is_none());
        assert!(path_from_open_song(&[]).is_none());
    }

    #[test]
    fn score_cells_match_the_console_font() {
        let mut lf: LOGFONTW = unsafe { std::mem::zeroed() };
        copy_face(&mut lf, "Lucida Console");
        lf.lfHeight = -16;
        lf.lfWeight = FW_NORMAL as i32;
        lf.lfCharSet = DEFAULT_CHARSET;
        lf.lfQuality = DEFAULT_QUALITY;
        lf.lfPitchAndFamily = FIXED_PITCH | FF_MODERN;
        let font = unsafe { CreateFontIndirectW(&lf) } as isize;
        assert_ne!(font, 0);
        let (w, h) = score_cell_size(font);
        unsafe { DeleteObject(font as _) };
        assert!(w >= 10, "cell width {w}");
        assert!(h >= 16, "cell height {h}");
    }
}


