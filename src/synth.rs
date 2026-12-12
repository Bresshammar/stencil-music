//! In-process FluidSynth. GeneralUser GS is the default bank. FluidR3 GM is
//! the larger bank. Interpolation stays at FluidSynth's 4th-order default.
//! Do not call fluid_synth_set_interp_method.
//!
//! The audio thread renders under the synth lock, then calls waveOutWrite
//! after releasing it. Bank swaps take only this lock, not the player lock.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::{FALSE, FreeLibrary, HANDLE, HMODULE};
use windows_sys::Win32::Globalization::{WideCharToMultiByte, CP_ACP};
use windows_sys::Win32::Media::Audio::{
    waveOutClose, waveOutOpen, waveOutPrepareHeader, waveOutReset, waveOutUnprepareHeader, waveOutWrite,
    CALLBACK_EVENT, WAVEFORMATEX, WAVEHDR, WAVE_FORMAT_PCM, WAVE_MAPPER, WHDR_DONE, WHDR_INQUEUE, WHDR_PREPARED,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentThread, SetEvent, SetThreadPriority, WaitForSingleObject, THREAD_PRIORITY_HIGHEST,
};

const RATE: u32 = 44100;
const FRAMES: usize = 128;
const BUFS: usize = 8;
const BANK_COUNT: i32 = 2;

const BANK_LEAF: [&str; 2] = ["GeneralUser-GS.sf2", "FluidR3_GM.sf2"];
const BANK_MISSING: [&str; 2] = [
    "Could not load synth\\GeneralUser-GS.sf2.",
    "Could not load synth\\FluidR3_GM.sf2.",
];

/// XG mallet and bell variations whose capital GM program is Crystal or Soundtrack.
/// Soft Crystal (98, 65) is intentionally absent.
const XG_BELL: [(u8, u8, u8); 15] = [
    (98, 14, 10),
    (98, 18, 10),
    (98, 35, 9),
    (98, 40, 9),
    (98, 41, 8),
    (98, 42, 8),
    (98, 64, 12),
    (98, 66, 9),
    (98, 67, 9),
    (98, 68, 9),
    (98, 69, 9),
    (98, 70, 14),
    (98, 71, 14),
    (98, 72, 14),
    (97, 35, 9),
];

type FnNewSettings = unsafe extern "system" fn() -> *mut c_void;
type FnDelSettings = unsafe extern "system" fn(*mut c_void);
type FnSetNum = unsafe extern "system" fn(*mut c_void, *const i8, f64) -> i32;
type FnSetInt = unsafe extern "system" fn(*mut c_void, *const i8, i32) -> i32;
type FnNewSynth = unsafe extern "system" fn(*mut c_void) -> *mut c_void;
type FnDelSynth = unsafe extern "system" fn(*mut c_void);
type FnSfLoad = unsafe extern "system" fn(*mut c_void, *const i8, i32) -> i32;
type FnSfUnload = unsafe extern "system" fn(*mut c_void, i32, i32) -> i32;
type FnNoteOn = unsafe extern "system" fn(*mut c_void, i32, i32, i32) -> i32;
type FnNoteOff = unsafe extern "system" fn(*mut c_void, i32, i32) -> i32;
type FnCc = unsafe extern "system" fn(*mut c_void, i32, i32, i32) -> i32;
type FnSysex = unsafe extern "system" fn(*mut c_void, *const i8, i32, *mut i8, *mut i32, *mut i32, i32) -> i32;
type FnBend = unsafe extern "system" fn(*mut c_void, i32, i32) -> i32;
type FnProg = unsafe extern "system" fn(*mut c_void, i32, i32) -> i32;
type FnProgSelect = unsafe extern "system" fn(*mut c_void, i32, i32, i32, i32) -> i32;
type FnGetSfont = unsafe extern "system" fn(*mut c_void, i32) -> *mut c_void;
type FnGetPreset = unsafe extern "system" fn(*mut c_void, i32, i32) -> *mut c_void;
type FnCPress = unsafe extern "system" fn(*mut c_void, i32, i32) -> i32;
type FnKPress = unsafe extern "system" fn(*mut c_void, i32, i32, i32) -> i32;
type FnSoundsOff = unsafe extern "system" fn(*mut c_void, i32) -> i32;
type FnWrite = unsafe extern "system" fn(*mut c_void, i32, *mut c_void, i32, i32, *mut c_void, i32, i32) -> i32;

#[derive(Clone, Copy, Default)]
struct Fns {
    del_settings: Option<FnDelSettings>,
    del_synth: Option<FnDelSynth>,
    sfload: Option<FnSfLoad>,
    sfunload: Option<FnSfUnload>,
    noteon: Option<FnNoteOn>,
    noteoff: Option<FnNoteOff>,
    cc: Option<FnCc>,
    sysex: Option<FnSysex>,
    bend: Option<FnBend>,
    prog: Option<FnProg>,
    prog_select: Option<FnProgSelect>,
    get_sfont: Option<FnGetSfont>,
    get_preset: Option<FnGetPreset>,
    cpress: Option<FnCPress>,
    kpress: Option<FnKPress>,
    sounds_off: Option<FnSoundsOff>,
    write: Option<FnWrite>,
}

struct Inner {
    dll: HMODULE,
    settings: *mut c_void,
    synth: *mut c_void,
    fns: Fns,
    active: bool,
    loaded: bool,
    bank_index: i32,
    sfont_id: i32,
    xg: bool,
    cc0: [u8; 16],
    cc32: [u8; 16],
    error: String,
    wave: usize,
    event: usize,
    samples: Option<Box<[i16]>>,
    hdrs: [WAVEHDR; BUFS],
    prepared: [bool; BUFS],
}

unsafe impl Send for Inner {}

struct Synth {
    inner: Mutex<Inner>,
    quit: AtomicBool,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

unsafe impl Send for Synth {}
unsafe impl Sync for Synth {}

fn empty_hdr() -> WAVEHDR {
    unsafe { std::mem::zeroed() }
}

fn inner_new() -> Inner {
    Inner {
        dll: std::ptr::null_mut(),
        settings: std::ptr::null_mut(),
        synth: std::ptr::null_mut(),
        fns: Fns::default(),
        active: false,
        loaded: false,
        bank_index: 0,
        sfont_id: -1,
        xg: false,
        cc0: [0; 16],
        cc32: [0; 16],
        error: String::new(),
        wave: 0,
        event: 0,
        samples: None,
        hdrs: [empty_hdr(); BUFS],
        prepared: [false; BUFS],
    }
}

fn shared() -> &'static Synth {
    static SYNTH: OnceLock<Synth> = OnceLock::new();
    SYNTH.get_or_init(|| Synth {
        inner: Mutex::new(inner_new()),
        quit: AtomicBool::new(false),
        thread: Mutex::new(None),
    })
}

fn lock() -> std::sync::MutexGuard<'static, Inner> {
    shared().inner.lock().unwrap_or_else(|e| e.into_inner())
}

fn find_synth_file(leaf: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let mut dir = exe.parent()?.to_path_buf();
    for _ in 0..7 {
        let path = dir.join("synth").join(leaf);
        if path.is_file() {
            return Some(path);
        }
        if !dir.pop() {
            break;
        }
    }
    None
}

fn load_fn<T>(dll: HMODULE, name: &std::ffi::CStr) -> Option<T> {
    let proc_addr = unsafe { GetProcAddress(dll, name.as_ptr().cast()) };
    let proc_addr = proc_addr?;
    let addr = proc_addr as usize;
    if addr == 0 || std::mem::size_of::<T>() != std::mem::size_of::<usize>() {
        return None;
    }
    Some(unsafe { std::mem::transmute_copy(&addr) })
}

fn to_acp(path: &std::path::Path) -> Option<Vec<u8>> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let needed = unsafe { WideCharToMultiByte(CP_ACP, 0, wide.as_ptr(), -1, std::ptr::null_mut(), 0, std::ptr::null(), std::ptr::null_mut()) };
    if needed <= 0 {
        return None;
    }
    let mut buf = vec![0u8; needed as usize];
    let n = unsafe {
        WideCharToMultiByte(
            CP_ACP,
            0,
            wide.as_ptr(),
            -1,
            buf.as_mut_ptr(),
            needed,
            std::ptr::null(),
            std::ptr::null_mut(),
        )
    };
    if n <= 0 {
        return None;
    }
    Some(buf)
}

fn load_bank_file(g: &mut Inner, index: i32) -> Result<i32, ()> {
    if !(0..BANK_COUNT).contains(&index) || g.fns.sfload.is_none() || g.synth.is_null() {
        g.error = "Could not load the sound bank.".to_string();
        return Err(());
    }
    let Some(path) = find_synth_file(BANK_LEAF[index as usize]) else {
        g.error = BANK_MISSING[index as usize].to_string();
        return Err(());
    };
    let Some(acp) = to_acp(&path) else {
        g.error = BANK_MISSING[index as usize].to_string();
        return Err(());
    };
    let id = unsafe { g.fns.sfload.unwrap()(g.synth, acp.as_ptr().cast(), 1) };
    if id < 0 {
        g.error = BANK_MISSING[index as usize].to_string();
        return Err(());
    }
    Ok(id)
}

fn silence_all(g: &mut Inner) {
    let (Some(off), synth) = (g.fns.sounds_off, g.synth) else {
        return;
    };
    if synth.is_null() {
        return;
    }
    for ch in 0..16 {
        unsafe { off(synth, ch) };
    }
}

fn swap_bank_locked(g: &mut Inner, index: i32) -> bool {
    let old_index = g.bank_index;
    let old_id = g.sfont_id;
    silence_all(g);
    if let Some(unload) = g.fns.sfunload {
        if old_id >= 0 && !g.synth.is_null() {
            unsafe { unload(g.synth, old_id, 1) };
            g.sfont_id = -1;
            g.loaded = false;
        }
    }
    match load_bank_file(g, index) {
        Ok(new_id) => {
            g.sfont_id = new_id;
            g.loaded = true;
            g.bank_index = index;
            true
        }
        Err(()) => {
            let err = g.error.clone();
            if (0..BANK_COUNT).contains(&old_index) {
                if let Ok(back) = load_bank_file(g, old_index) {
                    g.sfont_id = back;
                    g.loaded = true;
                    g.bank_index = old_index;
                }
            }
            g.error = err;
            false
        }
    }
}

fn load_dll(g: &mut Inner) -> bool {
    if g.loaded && !g.synth.is_null() {
        return true;
    }
    if g.dll.is_null() {
        let Some(path) = find_synth_file("libfluidsynth-3.dll") else {
            g.error = "Could not find the SoundFont synthesizer.".to_string();
            return false;
        };
        let wide_path = {
            use std::os::windows::ffi::OsStrExt;
            path.as_os_str().encode_wide().chain(std::iter::once(0)).collect::<Vec<_>>()
        };
        let dll = unsafe {
            LoadLibraryExW(
                wide_path.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            )
        };
        if dll.is_null() {
            g.error = "Could not load FluidSynth (synth\\libfluidsynth-3.dll).".to_string();
            return false;
        }
        g.dll = dll;
    }
    macro_rules! one {
        ($field:ident, $name:expr) => {{
            if g.fns.$field.is_none() {
                match load_fn(g.dll, $name) {
                    Some(f) => g.fns.$field = Some(f),
                    None => {
                        g.error = "FluidSynth is missing a required export.".to_string();
                        return false;
                    }
                }
            }
        }};
    }
    let new_settings: Option<FnNewSettings> = load_fn(g.dll, c"new_fluid_settings");
    let set_num: Option<FnSetNum> = load_fn(g.dll, c"fluid_settings_setnum");
    let set_int: Option<FnSetInt> = load_fn(g.dll, c"fluid_settings_setint");
    let new_synth: Option<FnNewSynth> = load_fn(g.dll, c"new_fluid_synth");
    if new_settings.is_none()
        || set_num.is_none()
        || set_int.is_none()
        || new_synth.is_none()
        || load_fn::<FnDelSettings>(g.dll, c"delete_fluid_settings").is_none()
    {
        g.error = "FluidSynth is missing a required export.".to_string();
        return false;
    }
    g.fns.del_settings = load_fn(g.dll, c"delete_fluid_settings");
    g.fns.del_synth = load_fn(g.dll, c"delete_fluid_synth");
    one!(sfload, c"fluid_synth_sfload");
    one!(sfunload, c"fluid_synth_sfunload");
    one!(noteon, c"fluid_synth_noteon");
    one!(noteoff, c"fluid_synth_noteoff");
    one!(cc, c"fluid_synth_cc");
    one!(sysex, c"fluid_synth_sysex");
    one!(bend, c"fluid_synth_pitch_bend");
    one!(prog, c"fluid_synth_program_change");
    one!(prog_select, c"fluid_synth_program_select");
    one!(get_sfont, c"fluid_synth_get_sfont_by_id");
    one!(get_preset, c"fluid_sfont_get_preset");
    one!(cpress, c"fluid_synth_channel_pressure");
    one!(kpress, c"fluid_synth_key_pressure");
    one!(sounds_off, c"fluid_synth_all_sounds_off");
    one!(write, c"fluid_synth_write_s16");

    if g.synth.is_null() {
        if !g.settings.is_null() {
            if let Some(del) = g.fns.del_settings {
                unsafe { del(g.settings) };
            }
            g.settings = std::ptr::null_mut();
        }
        g.settings = unsafe { new_settings.unwrap()() };
        if g.settings.is_null() {
            g.error = "Could not create the SoundFont synthesizer.".to_string();
            return false;
        }
        unsafe {
            let set_num = set_num.unwrap();
            let set_int = set_int.unwrap();
            set_num(g.settings, c"synth.sample-rate".as_ptr(), RATE as f64);
            set_int(g.settings, c"synth.polyphony".as_ptr(), 384);
            set_int(g.settings, c"synth.midi-channels".as_ptr(), 16);
            set_num(g.settings, c"synth.gain".as_ptr(), 0.5);
            set_int(g.settings, c"synth.reverb.active".as_ptr(), 1);
            set_int(g.settings, c"synth.chorus.active".as_ptr(), 1);
            set_num(g.settings, c"synth.reverb.damp".as_ptr(), 0.3);
            set_num(g.settings, c"synth.reverb.level".as_ptr(), 0.7);
            set_num(g.settings, c"synth.reverb.room-size".as_ptr(), 0.5);
            set_num(g.settings, c"synth.reverb.width".as_ptr(), 0.8);
            set_num(g.settings, c"synth.chorus.depth".as_ptr(), 3.6);
            set_num(g.settings, c"synth.chorus.level".as_ptr(), 0.55);
            set_int(g.settings, c"synth.chorus.nr".as_ptr(), 4);
            set_num(g.settings, c"synth.chorus.speed".as_ptr(), 0.36);
            g.synth = new_synth.unwrap()(g.settings);
        }
        if g.synth.is_null() {
            g.error = "Could not create the SoundFont synthesizer.".to_string();
            return false;
        }
    }
    match load_bank_file(g, g.bank_index) {
        Ok(id) => {
            g.sfont_id = id;
            g.loaded = true;
            true
        }
        Err(()) => false,
    }
}

fn render_hdr(g: &mut Inner, i: usize) {
    let data = g.hdrs[i].lpData;
    let len = g.hdrs[i].dwBufferLength as usize;
    if g.active && !g.synth.is_null() {
        if let Some(write) = g.fns.write {
            unsafe {
                write(g.synth, FRAMES as i32, data.cast(), 0, 2, data.cast(), 1, 2);
            }
            return;
        }
    }
    if !data.is_null() && len > 0 {
        unsafe { std::ptr::write_bytes(data, 0, len) };
    }
}

fn audio_loop(event: usize) {
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
    let quit = &shared().quit;
    loop {
        if quit.load(Ordering::Acquire) {
            break;
        }
        let turned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| audio_turn(event)));
        if turned.is_err() {
            if quit.load(Ordering::Acquire) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
    }
}

fn audio_turn(event: usize) {
    let quit = &shared().quit;
    if event != 0 {
        unsafe { WaitForSingleObject(event as HANDLE, 30) };
    }
    if quit.load(Ordering::Acquire) {
        return;
    }
    let mut g = lock();
    // Refill releases conceptually after render. waveOutWrite is outside
    // the lock: copy the header pointers, drop, then write.
    let wave = g.wave;
    // Address of the header inside the mutex. addr_of_mut does not borrow,
    // so the lock can be released before waveOutWrite.
    let mut ptrs = [std::ptr::null_mut::<WAVEHDR>(); BUFS];
    for i in 0..BUFS {
        if g.hdrs[i].dwFlags & WHDR_INQUEUE != 0 {
            continue;
        }
        render_hdr(&mut g, i);
        g.hdrs[i].dwFlags &= !WHDR_DONE;
        ptrs[i] = std::ptr::addr_of_mut!(g.hdrs[i]);
    }
    drop(g);
    if quit.load(Ordering::Acquire) || wave == 0 {
        return;
    }
    for hdr in ptrs {
        if quit.load(Ordering::Acquire) {
            break;
        }
        if !hdr.is_null() {
            unsafe { waveOutWrite(wave as _, hdr, std::mem::size_of::<WAVEHDR>() as u32) };
        }
    }
}

fn ensure_audio(g: &mut Inner) -> bool {
    let restart = {
        let mut slot = shared().thread.lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|thread| thread.is_finished()) {
            if let Some(thread) = slot.take() {
                drop(slot);
                let _ = thread.join();
                true
            } else {
                false
            }
        } else if slot.is_some() {
            return true;
        } else {
            false
        }
    };
    if restart && g.wave != 0 {
        unsafe { waveOutReset(g.wave as _) };
    }
    if g.event == 0 {
        let ev = unsafe { CreateEventW(std::ptr::null(), FALSE, FALSE, std::ptr::null()) };
        if ev.is_null() {
            g.error = "Could not start SoundFont audio.".to_string();
            return false;
        }
        g.event = ev as usize;
    }
    if g.wave == 0 {
        let mut fmt: WAVEFORMATEX = unsafe { std::mem::zeroed() };
        fmt.wFormatTag = WAVE_FORMAT_PCM as u16;
        fmt.nChannels = 2;
        fmt.nSamplesPerSec = RATE;
        fmt.wBitsPerSample = 16;
        fmt.nBlockAlign = 4;
        fmt.nAvgBytesPerSec = RATE * 4;
        let mut wave = std::ptr::null_mut();
        let rc = unsafe { waveOutOpen(&mut wave, WAVE_MAPPER, &fmt, g.event, 0, CALLBACK_EVENT) };
        if rc != 0 || wave.is_null() {
            g.error = "Could not open the audio device for the SoundFont.".to_string();
            return false;
        }
        g.wave = wave as usize;
    }
    let bytes = FRAMES * 2 * std::mem::size_of::<i16>();
    if g.samples.is_none() {
        g.samples = Some(vec![0i16; FRAMES * 2 * BUFS].into_boxed_slice());
    }
    let base = g.samples.as_mut().unwrap().as_mut_ptr();
    for i in 0..BUFS {
        if g.prepared[i] {
            continue;
        }
        g.hdrs[i] = empty_hdr();
        g.hdrs[i].lpData = unsafe { base.add(i * FRAMES * 2) }.cast();
        g.hdrs[i].dwBufferLength = bytes as u32;
        let rc = unsafe { waveOutPrepareHeader(g.wave as _, &mut g.hdrs[i], std::mem::size_of::<WAVEHDR>() as u32) };
        if rc != 0 {
            g.error = "Could not start SoundFont audio.".to_string();
            return false;
        }
        g.prepared[i] = true;
    }
    g.active = true;
    // The audio thread does not exist yet, so this prime cannot race it.
    for i in 0..BUFS {
        if g.hdrs[i].dwFlags & WHDR_INQUEUE != 0 {
            continue;
        }
        render_hdr(g, i);
        g.hdrs[i].dwFlags &= !WHDR_DONE;
        unsafe { waveOutWrite(g.wave as _, &mut g.hdrs[i], std::mem::size_of::<WAVEHDR>() as u32) };
    }
    let event = g.event;
    shared().quit.store(false, Ordering::Release);
    let thread = std::thread::Builder::new()
        .name("stencil-music-audio".to_string())
        .spawn(move || audio_loop(event));
    match thread {
        Ok(t) => {
            *shared().thread.lock().unwrap_or_else(|e| e.into_inner()) = Some(t);
            true
        }
        Err(_) => {
            g.active = false;
            if g.wave != 0 {
                unsafe { waveOutReset(g.wave as _) };
            }
            g.error = "Could not start SoundFont audio.".to_string();
            false
        }
    }
}

pub(crate) fn start() -> bool {
    let mut g = lock();
    g.error.clear();
    if !load_dll(&mut g) {
        return false;
    }
    if g.synth.is_null() {
        g.error = "Could not start the SoundFont synthesizer.".to_string();
        return false;
    }
    if !ensure_audio(&mut g) {
        return false;
    }
    g.active = true;
    true
}

pub(crate) fn deactivate() {
    let mut g = lock();
    g.active = false;
    silence_all(&mut g);
}

pub(crate) fn is_ready() -> bool {
    let g = lock();
    !g.synth.is_null() && g.wave != 0
}

pub(crate) fn bank_index() -> i32 {
    lock().bank_index
}

pub(crate) fn error() -> String {
    lock().error.clone()
}

pub(crate) fn select_bank(index: i32) -> bool {
    if !(0..BANK_COUNT).contains(&index) {
        lock().error = "Could not load the sound bank.".to_string();
        return false;
    }
    if find_synth_file(BANK_LEAF[index as usize]).is_none() {
        lock().error = BANK_MISSING[index as usize].to_string();
        return false;
    }
    let mut g = lock();
    if g.synth.is_null() {
        g.bank_index = index;
        g.error.clear();
        return true;
    }
    if index == g.bank_index && g.loaded {
        return true;
    }
    let ok = swap_bank_locked(&mut g, index);
    if ok {
        g.error.clear();
    }
    ok
}

fn xg_bell_gm(prog: i32, lsb: i32) -> i32 {
    if !(0..=127).contains(&prog) || !(0..=127).contains(&lsb) {
        return -1;
    }
    for row in XG_BELL {
        if row.0 as i32 == prog && row.1 as i32 == lsb {
            return row.2 as i32;
        }
    }
    -1
}

fn clear_xg_banks(g: &mut Inner) {
    g.cc0 = [0; 16];
    g.cc32 = [0; 16];
}

fn note_xg_sysex(g: &mut Inner, p: &[u8]) {
    if p.is_empty() {
        return;
    }
    let xg_on = p.len() >= 7
        && p[0] == 0x43
        && p[1] & 0xF0 == 0x10
        && p[2] == 0x4C
        && p[3] == 0x00
        && p[4] == 0x00
        && p[5] == 0x7E
        && p[6] == 0x00;
    let gm_on = p.len() >= 4 && p[0] == 0x7E && p[2] == 0x09 && (p[3] == 0x01 || p[3] == 0x03);
    let gs_reset = p.len() >= 8
        && p[0] == 0x41
        && p[1] & 0xF0 == 0x10
        && p[2] == 0x42
        && p[3] == 0x12
        && p[4] == 0x40
        && p[5] == 0x00
        && p[6] == 0x7F
        && p[7] == 0x00;
    if !xg_on && !gm_on && !gs_reset {
        return;
    }
    g.xg = xg_on;
    clear_xg_banks(g);
}

fn font_has_preset(g: &Inner, bank: i32, prog: i32) -> bool {
    let (Some(get_sf), Some(get_pre)) = (g.fns.get_sfont, g.fns.get_preset) else {
        return false;
    };
    if g.synth.is_null() || g.sfont_id < 0 {
        return false;
    }
    let sf = unsafe { get_sf(g.synth, g.sfont_id) };
    if sf.is_null() {
        return false;
    }
    !unsafe { get_pre(sf, bank, prog) }.is_null()
}

fn remap_xg(g: &mut Inner, ch: i32, prog: i32) {
    if !g.xg || g.fns.prog_select.is_none() || g.synth.is_null() || g.sfont_id < 0 {
        return;
    }
    if !(0..=15).contains(&ch) || g.cc0[ch as usize] >= 120 {
        return;
    }
    let lsb = g.cc32[ch as usize] as i32;
    if lsb == 0 {
        return;
    }
    let select = g.fns.prog_select.unwrap();
    let synth = g.synth;
    let id = g.sfont_id;
    if font_has_preset(g, lsb, prog) {
        unsafe { select(synth, ch, id, lsb, prog) };
        return;
    }
    let gm = xg_bell_gm(prog, lsb);
    if gm < 0 {
        return;
    }
    unsafe { select(synth, ch, id, 0, gm) };
}

fn short_body(g: &mut Inner, msg: u32) {
    let status = (msg & 0xFF) as u8;
    let d1 = ((msg >> 8) & 0x7F) as i32;
    let d2 = ((msg >> 16) & 0x7F) as i32;
    let cmd = status & 0xF0;
    let ch = (status & 0x0F) as i32;
    let Some(synth) = (!g.synth.is_null()).then_some(g.synth) else {
        return;
    };
    if cmd == 0x80 || (cmd == 0x90 && d2 == 0) {
        if let Some(f) = g.fns.noteoff {
            unsafe { f(synth, ch, d1) };
        }
    } else if cmd == 0x90 {
        if let Some(f) = g.fns.noteon {
            unsafe { f(synth, ch, d1, d2) };
        }
    } else if cmd == 0xA0 {
        if let Some(f) = g.fns.kpress {
            unsafe { f(synth, ch, d1, d2) };
        }
    } else if cmd == 0xB0 {
        if d1 == 0 {
            g.cc0[ch as usize] = d2 as u8;
        } else if d1 == 32 {
            g.cc32[ch as usize] = d2 as u8;
        }
        if let Some(f) = g.fns.cc {
            unsafe { f(synth, ch, d1, d2) };
        }
    } else if cmd == 0xC0 {
        if let Some(f) = g.fns.prog {
            unsafe { f(synth, ch, d1) };
        }
        remap_xg(g, ch, d1);
    } else if cmd == 0xD0 {
        if let Some(f) = g.fns.cpress {
            unsafe { f(synth, ch, d1) };
        }
    } else if cmd == 0xE0 {
        if let Some(f) = g.fns.bend {
            unsafe { f(synth, ch, d1 | (d2 << 7)) };
        }
    }
}

pub(crate) fn short_msg(msg: u32) {
    let mut g = lock();
    if g.synth.is_null() {
        return;
    }
    short_body(&mut g, msg);
}

pub(crate) fn sysex(data: &[u8]) {
    if data.len() < 2 {
        return;
    }
    let mut p = data;
    if p[0] == 0xF0 {
        p = &p[1..];
    }
    if !p.is_empty() && p[p.len() - 1] == 0xF7 {
        p = &p[..p.len() - 1];
    }
    if p.is_empty() {
        return;
    }
    let mut g = lock();
    let (Some(sysex_fn), synth) = (g.fns.sysex, g.synth) else {
        return;
    };
    if synth.is_null() {
        return;
    }
    let mut resp = [0i8; 64];
    let mut rlen = resp.len() as i32;
    let mut handled = 0i32;
    unsafe {
        sysex_fn(synth, p.as_ptr().cast(), p.len() as i32, resp.as_mut_ptr(), &mut rlen, &mut handled, 0);
    }
    note_xg_sysex(&mut g, p);
}

pub(crate) fn shutdown() {
    let synth = shared();
    synth.quit.store(true, Ordering::Release);
    let thread = {
        let g = lock();
        if g.event != 0 {
            unsafe { SetEvent(g.event as HANDLE) };
        }
        // Join before waveOutReset. Reset overlapping waveOutWrite can deadlock.
        synth.thread.lock().unwrap_or_else(|e| e.into_inner()).take()
    };
    if let Some(thread) = thread {
        let _ = thread.join();
    }
    let mut g = lock();
    g.active = false;
    if g.wave != 0 {
        unsafe { waveOutReset(g.wave as _) };
        for i in 0..BUFS {
            if g.prepared[i] || g.hdrs[i].dwFlags & WHDR_PREPARED != 0 {
                unsafe { waveOutUnprepareHeader(g.wave as _, &mut g.hdrs[i], std::mem::size_of::<WAVEHDR>() as u32) };
            }
        }
        unsafe { waveOutClose(g.wave as _) };
        g.wave = 0;
    }
    if g.event != 0 {
        unsafe { windows_sys::Win32::Foundation::CloseHandle(g.event as HANDLE) };
        g.event = 0;
    }
    g.samples = None;
    g.prepared = [false; BUFS];
    if !g.synth.is_null() {
        if let Some(del) = g.fns.del_synth {
            unsafe { del(g.synth) };
        }
        g.synth = std::ptr::null_mut();
    }
    if !g.settings.is_null() {
        if let Some(del) = g.fns.del_settings {
            unsafe { del(g.settings) };
        }
        g.settings = std::ptr::null_mut();
    }
    g.fns = Fns::default();
    if !g.dll.is_null() {
        unsafe { FreeLibrary(g.dll) };
        g.dll = std::ptr::null_mut();
    }
    g.loaded = false;
    g.sfont_id = -1;
}
