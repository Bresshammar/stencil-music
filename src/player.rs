//! Playback clock, WinMM output, and the SoundFont device.
//!
//! Device 0 is the SoundFont. It has no WinMM handle. Callers must not treat
//! a null output handle as "drop every event": that guard is
//! `device_index != 0 && out == 0`.
//!
//! The MIDI thread posts `WM_MIDI_STATUS`. It does not send it. Dialogs run
//! only after this lock is released.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;

use windows_sys::Win32::Foundation::{CloseHandle, FALSE, HANDLE, HWND};
use windows_sys::Win32::Media::Audio::{
    midiOutClose, midiOutGetDevCapsW, midiOutGetNumDevs, midiOutLongMsg, midiOutOpen, midiOutPrepareHeader,
    midiOutReset, midiOutShortMsg, midiOutUnprepareHeader, CALLBACK_NULL, MHDR_DONE, MHDR_PREPARED, MIDIHDR,
    MIDIERR_NOTREADY, MIDIOUTCAPSW, HMIDIOUT,
};
use windows_sys::Win32::Media::{timeBeginPeriod, timeEndPeriod, MMSYSERR_NOERROR, TIMERR_NOERROR};
use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, SYNCHRONIZE};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateWaitableTimerExW, CreateWaitableTimerW, GetCurrentThread, SetEvent, SetThreadPriority,
    SetWaitableTimer, Sleep, WaitForMultipleObjects, WaitForSingleObject, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
    INFINITE, THREAD_PRIORITY_HIGHEST, TIMER_MODIFY_STATE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, MB_ICONERROR, WM_APP};

use crate::screen::Screen;
use crate::smf::{self, Song};
use crate::synth;
use crate::wide::{self, wide_raw};

pub const WM_MIDI_STATUS: u32 = WM_APP + 1;

const SPEEDS: [i32; 14] = [50, 60, 67, 75, 80, 85, 90, 95, 100, 110, 125, 150, 175, 200];
const GM_ON: [u8; 6] = [0xF0, 0x7E, 0x7F, 0x09, 0x01, 0xF7];
const MIDI_MAPPER: u32 = 0xFFFF_FFFF;
const MAX_FILE: u64 = 32 * 1024 * 1024;

static PRE_SPEED: AtomicI32 = AtomicI32::new(100);
static RT: OnceLock<Rt> = OnceLock::new();

struct Rt {
    state: Mutex<State>,
    thread: Mutex<Option<JoinHandle<()>>>,
    ok: AtomicBool,
}

struct State {
    song: Option<Song>,
    out: usize,
    notify: isize,
    index: u32,
    /// QPC reading at which `anchor_elapsed` was true. Elapsed wall time is
    /// `anchor_elapsed + now - anchor_qpc`, so a slower speed can sit past uptime.
    anchor_qpc: u64,
    anchor_elapsed: u64,
    pause_elapsed_us: u64,
    playing: bool,
    paused: bool,
    loop_on: bool,
    division: u16,
    speed: i32,
    device_index: u32,
    vel: [[u8; 128]; 16],
    /// Notes silenced by all-notes-off while the sustain pedal is down.
    /// They stay in `vel` until the pedal lifts.
    pending_off: [[bool; 128]; 16],
    sustain: [u8; 16],
    quit: bool,
    hdr: MIDIHDR,
    sx: Option<Box<[u8]>>,
    qpc_freq: i64,
    wake: usize,
    timer: usize,
    timer_period: bool,
}

// Win32 handles and the MIDI header pointer are used under this lock, or as
// copies on the MIDI thread. The header allocation stays put for the life of
// the state.
unsafe impl Send for State {}

pub struct Player;

impl Player {
    pub fn is_midi_path(path: &OsStr) -> bool {
        let wide: Vec<u16> = path.encode_wide().collect();
        ends_with_ascii_ignore(&wide, &[b'.' as u16, b'm' as u16, b'i' as u16, b'd' as u16])
            || ends_with_ascii_ignore(
                &wide,
                &[b'.' as u16, b'm' as u16, b'i' as u16, b'd' as u16, b'i' as u16],
            )
    }

    pub fn load_file(owner: isize, path: &Path) -> bool {
        let meta = match std::fs::metadata(path) {
            Ok(m) => m,
            Err(_) => {
                message_box(owner, "Could not open the MIDI file.");
                return false;
            }
        };
        let len = meta.len();
        if len == 0 || len > MAX_FILE {
            message_box(owner, "MIDI file is empty or too large.");
            return false;
        }
        let data = match std::fs::read(path) {
            Ok(d) if d.len() as u64 == len => d,
            _ => {
                message_box(owner, "Failed to read the MIDI file.");
                return false;
            }
        };
        let mut song = match smf::parse_smf(&data) {
            Ok(song) => song,
            Err(err) => {
                message_box(owner, err);
                return false;
            }
        };
        song.name = leaf_wide(path);
        let rt = ensure();
        {
            let mut g = lock(rt);
            stop_locked(&mut g);
            g.division = if song.division == 0 { 480 } else { song.division };
            g.index = 0;
            g.song = Some(song);
        }
        wake(rt);
        true
    }

    pub fn play(hwnd: isize) {
        let rt = ensure();
        if !rt.ok.load(Ordering::Acquire) {
            message_box(hwnd, "Could not start the MIDI clock.");
            return;
        }
        let err = {
            let mut g = lock(rt);
            let has = g
                .song
                .as_ref()
                .map(|s| !s.events.is_empty() && !s.order.is_empty())
                .unwrap_or(false);
            if !has {
                return;
            }
            g.notify = hwnd;
            if let Err(why) = open_device(&mut g) {
                Some(why)
            } else if g.paused {
                let now = qpc_now(g.qpc_freq);
                g.anchor_qpc = now;
                g.anchor_elapsed = g.pause_elapsed_us;
                g.paused = false;
                g.playing = true;
                restore_notes(&mut g);
                None
            } else {
                send_tracked_offs(&mut g, true);
                reset_channels(&mut g, false);
                g.index = 0;
                g.pause_elapsed_us = 0;
                g.anchor_qpc = qpc_now(g.qpc_freq);
                g.anchor_elapsed = opening_skip_us(&g);
                g.paused = false;
                g.playing = true;
                None
            }
        };
        if let Some(err) = err {
            message_box(hwnd, &err);
            return;
        }
        wake(rt);
    }

    pub fn pause() {
        let Some(rt) = RT.get() else { return };
        {
            let mut g = lock(rt);
            if !g.playing || g.paused {
                return;
            }
            g.pause_elapsed_us = wall_elapsed(&g);
            g.playing = false;
            g.paused = true;
            send_tracked_offs(&mut g, false);
        }
        wake(rt);
    }

    pub fn stop() {
        let Some(rt) = RT.get() else { return };
        {
            let mut g = lock(rt);
            stop_locked(&mut g);
        }
        wake(rt);
    }

    pub fn set_loop(on: bool) {
        lock(ensure()).loop_on = on;
    }

    pub fn get_loop() -> bool {
        let Some(rt) = RT.get() else { return false };
        lock(rt).loop_on
    }

    pub fn has_song() -> bool {
        let Some(rt) = RT.get() else { return false };
        song_loaded(&lock(rt))
    }

    pub fn is_playing() -> bool {
        let Some(rt) = RT.get() else { return false };
        lock(rt).playing
    }

    pub fn is_paused() -> bool {
        let Some(rt) = RT.get() else { return false };
        lock(rt).paused
    }

    pub fn shutdown() {
        let Some(rt) = RT.get() else { return };
        {
            let mut g = lock(rt);
            g.quit = true;
            g.notify = 0;
            stop_locked(&mut g);
        }
        wake(rt);
        // Join before the timer and wake handles are closed.
        let thread = rt.thread.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(thread) = thread {
            let _ = thread.join();
        }
        let (wake_h, timer_h, period) = {
            let mut g = lock(rt);
            close_device(&mut g);
            g.song = None;
            g.division = 480;
            let wake_h = g.wake;
            g.wake = 0;
            let timer_h = g.timer;
            g.timer = 0;
            let period = g.timer_period;
            g.timer_period = false;
            (wake_h, timer_h, period)
        };
        if wake_h != 0 {
            unsafe { CloseHandle(wake_h as HANDLE) };
        }
        if timer_h != 0 {
            unsafe { CloseHandle(timer_h as HANDLE) };
        }
        if period {
            unsafe { timeEndPeriod(1) };
        }
        synth::shutdown();
    }

    pub fn set_speed(percent: i32) {
        let percent = snap_speed(if percent > 0 { percent } else { 100 });
        let Some(rt) = RT.get() else {
            PRE_SPEED.store(percent, Ordering::Relaxed);
            return;
        };
        {
            let mut g = lock(rt);
            if percent == g.speed {
                return;
            }
            let musical = musical_us(&g);
            g.speed = percent;
            if g.playing && !g.paused {
                let new_wall = scale_us(musical, 100, percent as u64);
                g.anchor_qpc = qpc_now(g.qpc_freq);
                g.anchor_elapsed = new_wall;
            } else if g.paused {
                g.pause_elapsed_us = scale_us(musical, 100, percent as u64);
            }
        }
        wake(rt);
    }

    pub fn get_speed() -> i32 {
        let Some(rt) = RT.get() else {
            return PRE_SPEED.load(Ordering::Relaxed);
        };
        lock(rt).speed
    }

    pub fn nudge_speed(dir: i32) {
        let cur_speed = if let Some(rt) = RT.get() {
            lock(rt).speed
        } else {
            PRE_SPEED.load(Ordering::Relaxed)
        };
        let mut cur = 0i32;
        for (i, speed) in SPEEDS.iter().enumerate() {
            if *speed <= cur_speed {
                cur = i as i32;
            }
        }
        let n = SPEEDS.len() as i32;
        let mut cur = cur + dir;
        if cur < 0 {
            cur = 0;
        }
        if cur >= n {
            cur = n - 1;
        }
        Player::set_speed(SPEEDS[cur as usize]);
    }

    pub fn save_file(owner: isize, path: &Path) -> bool {
        let Some(rt) = RT.get() else { return false };
        let (song, division, speed) = {
            let g = lock(rt);
            let Some(song) = g.song.as_ref() else { return false };
            if song.events.is_empty() {
                return false;
            }
            let mut snap = song.light_copy();
            snap.division = if g.division != 0 { g.division } else { song.division };
            let division = snap.division;
            let speed = g.speed;
            (snap, division, speed)
        };
        let bytes = smf::save_bytes(&song, division, speed);
        if !write_replacing(path, &bytes) {
            message_box(owner, "Could not save the MIDI file.");
            return false;
        }
        true
    }

    pub fn output_count() -> u32 {
        capped_devs() + 2
    }

    pub fn output_name(index: u32) -> Vec<u16> {
        if index == 0 {
            return wide_raw("SoundFont");
        }
        if index == 1 {
            return wide_raw("MIDI Mapper");
        }
        if index > 31 {
            return Vec::new();
        }
        let mut caps: MIDIOUTCAPSW = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            midiOutGetDevCapsW((index - 2) as usize, &mut caps, std::mem::size_of::<MIDIOUTCAPSW>() as u32)
        };
        if rc != MMSYSERR_NOERROR {
            return wide_raw(&format!("MIDI Output {}", index - 1));
        }
        let name = unsafe { std::ptr::addr_of!(caps.szPname).read_unaligned() };
        let n = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        name[..n].to_vec()
    }

    pub fn output_index() -> u32 {
        let Some(rt) = RT.get() else { return 0 };
        lock(rt).device_index
    }

    pub fn select_output(owner: isize, index: u32) -> bool {
        let n = capped_devs();
        if index > n + 1 {
            return false;
        }
        let rt = ensure();
        enum Done {
            Same,
            Ok,
            Err(String),
        }
        let done = {
            let mut g = lock(rt);
            let ready = if index == 0 { synth::is_ready() } else { g.out != 0 };
            if index == g.device_index && ready {
                Done::Same
            } else {
                stop_locked(&mut g);
                if !close_device(&mut g) {
                    Done::Err("Could not close the MIDI output.".to_string())
                } else if index == 0 {
                    if synth::start() {
                        g.device_index = 0;
                        Done::Ok
                    } else {
                        let why = synth::error();
                        if why.is_empty() {
                            Done::Err("Could not open the SoundFont.".to_string())
                        } else {
                            Done::Err(why)
                        }
                    }
                } else {
                    synth::deactivate();
                    let id = if index == 1 { MIDI_MAPPER } else { index - 2 };
                    let mut probe: HMIDIOUT = std::ptr::null_mut();
                    let opened = unsafe { midiOutOpen(&mut probe, id, 0, 0, CALLBACK_NULL) };
                    if opened != MMSYSERR_NOERROR {
                        Done::Err("Could not open that MIDI output.".to_string())
                    } else {
                        unsafe { midiOutClose(probe) };
                        g.device_index = index;
                        Done::Ok
                    }
                }
            }
        };
        match done {
            Done::Same => true,
            Done::Ok => {
                wake(rt);
                true
            }
            Done::Err(err) => {
                wake(rt);
                message_box(owner, &err);
                false
            }
        }
    }

    pub fn status_text() -> Vec<u16> {
        let Some(rt) = RT.get() else { return Vec::new() };
        let g = lock(rt);
        let Some(song) = g.song.as_ref() else { return Vec::new() };
        if song.events.is_empty() {
            return Vec::new();
        }
        let state = if g.playing {
            "playing"
        } else if g.paused {
            "paused"
        } else {
            "stopped"
        };
        let mut out = Vec::new();
        push_str(&mut out, "MIDI: ");
        out.extend_from_slice(&song.name);
        push_str(&mut out, " [");
        push_str(&mut out, state);
        push_str(&mut out, "] ");
        push_str(&mut out, &format!("{}%", g.speed));
        out
    }

    pub fn file_name() -> Vec<u16> {
        let Some(rt) = RT.get() else { return Vec::new() };
        lock(rt).song.as_ref().map(|s| s.name.clone()).unwrap_or_default()
    }

    pub fn build_score() -> Option<Screen> {
        let rt = RT.get()?;
        let snap = {
            let g = lock(rt);
            let song = g.song.as_ref()?;
            if song.events.is_empty() {
                return None;
            }
            let mut snap = song.light_copy();
            snap.division = if g.division != 0 { g.division } else { song.division };
            snap
        };
        smf::build_score(&snap)
    }

    pub fn bank_index() -> i32 {
        synth::bank_index()
    }

    pub fn select_bank(index: i32) -> Result<(), String> {
        if synth::select_bank(index) {
            Ok(())
        } else {
            let err = synth::error();
            if err.is_empty() {
                Err("Could not load the sound bank.".to_string())
            } else {
                Err(err)
            }
        }
    }

    /// Musical position while playing or paused, measured on the playback clock.
    pub fn playing_place() -> Option<Resume> {
        let rt = RT.get()?;
        let g = lock(rt);
        if !song_loaded(&g) {
            return None;
        }
        if g.playing {
            Some(Resume { wall_us: wall_elapsed(&g), playing: true })
        } else if g.paused {
            Some(Resume { wall_us: g.pause_elapsed_us, playing: false })
        } else {
            None
        }
    }

    /// Continue at `place` after a stop. The worker replays events up to that clock.
    pub fn resume_at(hwnd: isize, place: Resume) {
        let rt = ensure();
        if !rt.ok.load(Ordering::Acquire) {
            message_box(hwnd, "Could not start the MIDI clock.");
            return;
        }
        let err = {
            let mut g = lock(rt);
            if !song_loaded(&g) {
                return;
            }
            g.notify = hwnd;
            if let Err(why) = open_device(&mut g) {
                Some(why)
            } else {
                reset_channels(&mut g, false);
                g.index = 0;
                g.vel = [[0; 128]; 16];
                g.pending_off = [[false; 128]; 16];
                g.sustain = [0; 16];
                if place.playing {
                    let now = qpc_now(g.qpc_freq);
                    g.pause_elapsed_us = 0;
                    g.anchor_qpc = now;
                    g.anchor_elapsed = place.wall_us;
                    g.paused = false;
                    g.playing = true;
                } else {
                    g.playing = false;
                    g.paused = true;
                    g.anchor_qpc = 0;
                    g.anchor_elapsed = 0;
                    g.pause_elapsed_us = place.wall_us;
                }
                None
            }
        };
        if let Some(err) = err {
            message_box(hwnd, &err);
            return;
        }
        wake(rt);
    }
}

/// A playback clock position captured before a bank change.
pub struct Resume {
    wall_us: u64,
    playing: bool,
}

fn create_rt() -> Rt {
    let mut freq = 0i64;
    unsafe { QueryPerformanceFrequency(&mut freq) };
    let wake = unsafe { CreateEventW(std::ptr::null(), FALSE, FALSE, std::ptr::null()) } as usize;
    let mut timer = unsafe {
        CreateWaitableTimerExW(
            std::ptr::null(),
            std::ptr::null(),
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_MODIFY_STATE | SYNCHRONIZE,
        )
    } as usize;
    let mut timer_period = false;
    if timer == 0 {
        timer = unsafe { CreateWaitableTimerW(std::ptr::null(), FALSE, std::ptr::null()) } as usize;
    }
    if timer == 0 && unsafe { timeBeginPeriod(1) } == TIMERR_NOERROR {
        timer_period = true;
    }
    let state = State {
        song: None,
        out: 0,
        notify: 0,
        index: 0,
        anchor_qpc: 0,
        anchor_elapsed: 0,
        pause_elapsed_us: 0,
        playing: false,
        paused: false,
        loop_on: false,
        division: 480,
        speed: PRE_SPEED.load(Ordering::Relaxed),
        device_index: 0,
        vel: [[0; 128]; 16],
        pending_off: [[false; 128]; 16],
        sustain: [0; 16],
        quit: false,
        hdr: unsafe { std::mem::zeroed() },
        sx: None,
        qpc_freq: freq,
        wake,
        timer,
        timer_period,
    };
    Rt {
        state: Mutex::new(state),
        thread: Mutex::new(None),
        ok: AtomicBool::new(false),
    }
}

fn ensure() -> &'static Rt {
    let rt = RT.get_or_init(create_rt);
    let mut slot = rt.thread.lock().unwrap_or_else(|e| e.into_inner());
    if slot.as_ref().is_some_and(|thread| thread.is_finished()) {
        if let Some(thread) = slot.take() {
            let _ = thread.join();
        }
    }
    if slot.is_none() {
        match std::thread::Builder::new().name("stencil-music-midi".to_string()).spawn(worker) {
            Ok(thread) => {
                *slot = Some(thread);
                let good = {
                    let g = lock(rt);
                    g.wake != 0 && g.qpc_freq > 0
                };
                rt.ok.store(good, Ordering::Release);
            }
            Err(_) => rt.ok.store(false, Ordering::Release),
        }
    }
    rt
}

fn lock(rt: &Rt) -> std::sync::MutexGuard<'_, State> {
    rt.state.lock().unwrap_or_else(|e| e.into_inner())
}

fn wake(rt: &Rt) {
    let wake = lock(rt).wake;
    if wake != 0 {
        unsafe { SetEvent(wake as HANDLE) };
    }
}

fn worker() {
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
    let Some(rt) = RT.get() else {
        return;
    };
    loop {
        let stepped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| worker_slice(rt)));
        let (wait_us, wake_h, timer_h, quit) = match stepped {
            Ok(step) => step,
            Err(_) => {
                let mut g = lock(rt);
                // stop_locked can panic if the device call that already failed
                // fails again. Keep this thread; ensure() only replaces it
                // after it has exited.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| stop_locked(&mut g)));
                g.playing = false;
                g.paused = false;
                post_status(&g);
                (1_000_000, g.wake, g.timer, g.quit)
            }
        };
        if quit {
            break;
        }
        if wait_us == 0 {
            continue;
        }
        let wait_us = wait_us.min(5_000_000);
        if timer_h != 0 {
            let due = -((wait_us as i64) * 10);
            let armed = unsafe { SetWaitableTimer(timer_h as HANDLE, &due, 0, None, std::ptr::null(), FALSE) };
            if armed != 0 && wake_h != 0 {
                let hs = [wake_h as HANDLE, timer_h as HANDLE];
                unsafe { WaitForMultipleObjects(2, hs.as_ptr(), FALSE, INFINITE) };
            } else if armed != 0 {
                unsafe { WaitForSingleObject(timer_h as HANDLE, INFINITE) };
            } else if wake_h != 0 {
                let ms = ((wait_us / 1000) as u32).max(1);
                unsafe { WaitForSingleObject(wake_h as HANDLE, ms) };
            } else {
                unsafe { Sleep(((wait_us / 1000) as u32).max(1)) };
            }
        } else if wake_h != 0 {
            let ms = ((wait_us / 1000) as u32).max(1);
            unsafe { WaitForSingleObject(wake_h as HANDLE, ms) };
        } else {
            break;
        }
    }
}

fn worker_slice(rt: &Rt) -> (u64, usize, usize, bool) {
    let mut g = lock(rt);
    if g.quit {
        return (0, g.wake, g.timer, true);
    }
    if g.playing {
        drain(&mut g);
    }
    if g.quit {
        return (0, g.wake, g.timer, true);
    }
    let mut wait_us = 1_000_000u64;
    if g.playing {
        if let Some(song) = g.song.as_ref() {
            if (g.index as usize) < song.order.len() {
                if let Some(ev) = song_event(song, g.index) {
                    let now = wall_elapsed(&g);
                    let due = event_due(g.speed, ev.play_us);
                    let dur = song
                        .order
                        .last()
                        .and_then(|at| song.events.get(*at as usize))
                        .map(|last| event_due(g.speed, last.play_us))
                        .unwrap_or(0);
                    wait_us = if due > now { due - now } else { 0 };
                    if g.loop_on && wait_us == 0 && dur < 20_000 {
                        wait_us = 20_000;
                    }
                } else {
                    stop_locked(&mut g);
                    post_status(&g);
                    wait_us = 1_000_000;
                }
            }
        }
    }
    (wait_us, g.wake, g.timer, g.quit)
}

fn drain(g: &mut State) {
    if !g.playing || g.paused || g.song.is_none() {
        return;
    }
    let mut spins = 0u32;
    while g.playing && !g.quit {
        let now = wall_elapsed(g);
        loop {
            if !g.playing || g.quit {
                break;
            }
            let Some(step) = next_due(g, now) else { break };
            dispatch(g, step.0, step.1, step.2, step.3.as_deref());
            g.index += 1;
        }
        if !g.playing || g.quit {
            break;
        }
        let done = g.song.as_ref().map(|s| g.index as usize >= s.order.len()).unwrap_or(true);
        if !done {
            break;
        }
        if !g.loop_on {
            end_song(g);
            break;
        }
        loop_restart(g);
        spins += 1;
        if spins >= 3 {
            break;
        }
    }
}

fn song_event(song: &Song, index: u32) -> Option<&smf::Event> {
    let at = *song.order.get(index as usize)?;
    song.events.get(at as usize)
}

fn next_due(g: &State, now: u64) -> Option<(u8, u8, u8, Option<Vec<u8>>)> {
    let song = g.song.as_ref()?;
    let ev = song_event(song, g.index)?;
    if event_due(g.speed, ev.play_us) > now {
        return None;
    }
    let sysex = if ev.status == 0xF0 { ev.sysex.clone() } else { None };
    Some((ev.status, ev.data1, ev.data2, sysex))
}

fn qpc_now(freq: i64) -> u64 {
    let mut c = 0i64;
    unsafe { QueryPerformanceCounter(&mut c) };
    if c <= 0 || freq <= 0 {
        return 0;
    }
    scale_us(c as u64, 1_000_000, freq as u64)
}

fn wall_elapsed(g: &State) -> u64 {
    if g.paused {
        return g.pause_elapsed_us;
    }
    if !g.playing {
        return 0;
    }
    anchored_elapsed(g.anchor_elapsed, g.anchor_qpc, qpc_now(g.qpc_freq))
}

fn anchored_elapsed(anchor_elapsed: u64, anchor_qpc: u64, now: u64) -> u64 {
    anchor_elapsed.saturating_add(now.saturating_sub(anchor_qpc))
}

fn event_due(speed: i32, play_us: u64) -> u64 {
    let speed = if speed > 0 { speed as u64 } else { 100 };
    scale_us(play_us, 100, speed)
}

/// `value * num / den`, saturating at `u64::MAX`. The product is widened so a
/// value near the top of `u64` stays exact after the division.
fn scale_us(value: u64, num: u64, den: u64) -> u64 {
    let den = if den == 0 { 1 } else { den };
    let scaled = (value as u128).saturating_mul(num as u128) / den as u128;
    u64::try_from(scaled).unwrap_or(u64::MAX)
}

/// Wall microseconds already elapsed when playback begins at the first note-on.
/// Setup events earlier in the file stay due and go out in the same burst.
fn opening_skip_us(g: &State) -> u64 {
    match g.song.as_ref() {
        Some(song) => event_due(g.speed, smf::first_note_us(song)),
        None => 0,
    }
}

fn musical_us(g: &State) -> u64 {
    let speed = if g.speed > 0 { g.speed as u64 } else { 100 };
    scale_us(wall_elapsed(g), speed, 100)
}

fn send_short(g: &State, msg: u32) {
    if g.device_index == 0 {
        synth::short_msg(msg);
        return;
    }
    if g.out == 0 {
        return;
    }
    for _ in 0..6 {
        let r = unsafe { midiOutShortMsg(g.out as HMIDIOUT, msg) };
        if r == MMSYSERR_NOERROR || r != MIDIERR_NOTREADY {
            return;
        }
        unsafe { Sleep(1) };
    }
}

fn long_msg_timeout_ms(bytes: u32) -> u32 {
    // 31250 baud, 10 bits per byte, plus a short margin. Cap the wait so a
    // huge dump cannot hold the player lock for minutes.
    let ms = (bytes as u64).saturating_mul(1000) / 3125 + 50;
    ms.min(30_000) as u32
}

fn hdr_flags(g: &State) -> u32 {
    unsafe { std::ptr::read_volatile(std::ptr::addr_of!(g.hdr.dwFlags)) }
}

fn wait_long_done(g: &State) {
    if g.out == 0 || hdr_flags(g) & MHDR_PREPARED == 0 {
        return;
    }
    let n = long_msg_timeout_ms(g.hdr.dwBufferLength);
    for _ in 0..n {
        if hdr_flags(g) & MHDR_DONE != 0 {
            return;
        }
        unsafe { Sleep(1) };
    }
}

fn finish_sysex(g: &mut State) -> bool {
    let prepared = hdr_flags(g) & MHDR_PREPARED != 0;
    if g.out == 0 || !prepared {
        if g.sx.is_some() && !prepared {
            g.sx = None;
            g.hdr = unsafe { std::mem::zeroed() };
        }
        return !prepared || g.out != 0;
    }
    wait_long_done(g);
    let rc = unsafe { midiOutUnprepareHeader(g.out as HMIDIOUT, &mut g.hdr, std::mem::size_of::<MIDIHDR>() as u32) };
    if rc != MMSYSERR_NOERROR {
        return false;
    }
    g.hdr = unsafe { std::mem::zeroed() };
    g.sx = None;
    true
}

fn send_sysex(g: &mut State, data: &[u8]) {
    if g.device_index == 0 {
        synth::sysex(data);
        return;
    }
    if g.out == 0 || data.is_empty() {
        return;
    }
    if !finish_sysex(g) {
        return;
    }
    let mut boxed = data.to_vec().into_boxed_slice();
    g.hdr = unsafe { std::mem::zeroed() };
    g.hdr.lpData = boxed.as_mut_ptr();
    g.hdr.dwBufferLength = boxed.len() as u32;
    g.hdr.dwBytesRecorded = boxed.len() as u32;
    let prepared = unsafe { midiOutPrepareHeader(g.out as HMIDIOUT, &mut g.hdr, std::mem::size_of::<MIDIHDR>() as u32) };
    if prepared != MMSYSERR_NOERROR {
        g.hdr = unsafe { std::mem::zeroed() };
        return;
    }
    // The box move does not relocate the bytes lpData already points at.
    g.sx = Some(boxed);
    let mut failed = true;
    for _ in 0..6 {
        let r = unsafe { midiOutLongMsg(g.out as HMIDIOUT, &g.hdr, std::mem::size_of::<MIDIHDR>() as u32) };
        if r == MMSYSERR_NOERROR {
            failed = false;
            break;
        }
        if r != MIDIERR_NOTREADY {
            break;
        }
        unsafe { Sleep(1) };
    }
    if failed {
        let rc = unsafe { midiOutUnprepareHeader(g.out as HMIDIOUT, &mut g.hdr, std::mem::size_of::<MIDIHDR>() as u32) };
        if rc == MMSYSERR_NOERROR {
            g.sx = None;
            g.hdr = unsafe { std::mem::zeroed() };
        }
    } else {
        // Short messages sent while this buffer is still queued return
        // MIDIERR_NOTREADY and would be dropped after a few retries.
        wait_long_done(g);
    }
}

fn send_tracked_offs(g: &mut State, clear_vel: bool) {
    for ch in 0..16u32 {
        if g.sustain[ch as usize] >= 64 {
            send_short(g, (0xB0 | ch) | (64 << 8));
        }
        for n in 0..128u32 {
            if g.vel[ch as usize][n as usize] == 0 {
                continue;
            }
            send_short(g, (0x80 | ch) | (n << 8));
            if clear_vel {
                g.vel[ch as usize][n as usize] = 0;
                g.pending_off[ch as usize][n as usize] = false;
            }
        }
        if clear_vel {
            g.sustain[ch as usize] = 0;
            g.pending_off[ch as usize] = [false; 128];
        }
    }
}

/// Velocity to restrike on resume. A note released by all-notes-off while the
/// pedal is down stays in `vel` until the pedal lifts, and must not sound again.
fn resume_velocity(g: &State, ch: usize, note: usize) -> u8 {
    if g.pending_off[ch][note] { 0 } else { g.vel[ch][note] }
}

fn restore_notes(g: &mut State) {
    for ch in 0..16u32 {
        for n in 0..128u32 {
            let vel = resume_velocity(g, ch as usize, n as usize);
            if vel == 0 {
                continue;
            }
            send_short(g, (0x90 | ch) | (n << 8) | ((vel as u32) << 16));
        }
        let sustain = g.sustain[ch as usize];
        if sustain >= 64 {
            send_short(g, (0xB0 | ch) | (64 << 8) | ((sustain as u32) << 16));
        }
    }
}

fn reset_channels(g: &mut State, all_sound_off: bool) {
    if g.device_index != 0 && g.out == 0 {
        return;
    }
    send_sysex(g, &GM_ON);
    for ch in 0..16u32 {
        if all_sound_off {
            send_short(g, (0xB0 | ch) | (120 << 8));
        }
        send_short(g, (0xB0 | ch) | (121 << 8));
        send_short(g, (0xB0 | ch) | (64 << 8));
        send_short(g, (0xE0 | ch) | (64 << 16));
        send_short(g, (0xB0 | ch) | (7 << 8) | (100 << 16));
        send_short(g, (0xB0 | ch) | (10 << 8) | (64 << 16));
        send_short(g, (0xB0 | ch) | (11 << 8) | (127 << 16));
        send_short(g, 0xC0 | ch);
        g.sustain[ch as usize] = 0;
    }
}

fn dispatch(g: &mut State, status: u8, data1: u8, data2: u8, sysex: Option<&[u8]>) {
    if g.device_index != 0 && g.out == 0 {
        return;
    }
    if status == 0xF0 {
        if let Some(data) = sysex {
            send_sysex(g, data);
        }
        return;
    }
    let cmd = status & 0xF0;
    if cmd < 0x80 || cmd > 0xE0 {
        return;
    }
    let d1 = data1 & 0x7F;
    let d2 = data2 & 0x7F;
    send_short(g, short_message(status, d1, d2));
    note_gate(g, status, d1, d2);
}

fn short_message(status: u8, data1: u8, data2: u8) -> u32 {
    let d1 = (data1 & 0x7F) as u32;
    let d2 = (data2 & 0x7F) as u32;
    if status & 0xF0 == 0xC0 || status & 0xF0 == 0xD0 {
        status as u32 | (d1 << 8)
    } else {
        status as u32 | (d1 << 8) | (d2 << 16)
    }
}

fn note_gate(g: &mut State, status: u8, data1: u8, data2: u8) {
    let cmd = status & 0xF0;
    if cmd < 0x80 || cmd > 0xE0 {
        return;
    }
    let ch = (status & 0x0F) as usize;
    let note = (data1 & 127) as usize;
    if cmd == 0x90 && data2 > 0 {
        g.vel[ch][note] = data2 & 127;
        g.pending_off[ch][note] = false;
    } else if cmd == 0x80 || (cmd == 0x90 && data2 == 0) {
        g.vel[ch][note] = 0;
        g.pending_off[ch][note] = false;
    } else if cmd == 0xB0 {
        let cc = data1 & 127;
        let val = data2 & 127;
        if cc == 64 {
            if g.sustain[ch] >= 64 && val < 64 {
                release_pending(g, ch);
            }
            g.sustain[ch] = val;
        } else if cc == 120 {
            g.vel[ch] = [0; 128];
            g.pending_off[ch] = [false; 128];
        } else if (123..=127).contains(&cc) {
            if g.sustain[ch] < 64 {
                g.vel[ch] = [0; 128];
                g.pending_off[ch] = [false; 128];
            } else {
                for n in 0..128 {
                    if g.vel[ch][n] != 0 {
                        g.pending_off[ch][n] = true;
                    }
                }
            }
        }
    }
}

fn release_pending(g: &mut State, ch: usize) {
    for n in 0..128 {
        if g.pending_off[ch][n] {
            g.vel[ch][n] = 0;
            g.pending_off[ch][n] = false;
        }
    }
}

fn close_device(g: &mut State) -> bool {
    if g.out == 0 {
        return true;
    }
    let out = g.out as HMIDIOUT;
    unsafe { midiOutReset(out) };
    if hdr_flags(g) & MHDR_PREPARED != 0 {
        for _ in 0..50 {
            if hdr_flags(g) & MHDR_DONE != 0 {
                break;
            }
            unsafe { Sleep(1) };
        }
        let rc = unsafe { midiOutUnprepareHeader(out, &mut g.hdr, std::mem::size_of::<MIDIHDR>() as u32) };
        if rc != MMSYSERR_NOERROR {
            for _ in 0..50 {
                if hdr_flags(g) & MHDR_DONE != 0 {
                    break;
                }
                unsafe { Sleep(1) };
            }
            let _ = unsafe { midiOutUnprepareHeader(out, &mut g.hdr, std::mem::size_of::<MIDIHDR>() as u32) };
        }
    }
    // Close fails while a header is still prepared. Leave the buffer in place
    // so the driver does not write into freed memory.
    if unsafe { midiOutClose(out) } != MMSYSERR_NOERROR {
        return false;
    }
    g.hdr = unsafe { std::mem::zeroed() };
    g.sx = None;
    g.out = 0;
    true
}

fn open_device(g: &mut State) -> Result<(), String> {
    if ensure_device(g) {
        Ok(())
    } else if g.out != 0 {
        Err("Could not close the MIDI output.".to_string())
    } else if g.device_index == 0 {
        let err = synth::error();
        if err.is_empty() {
            Err("Could not open the SoundFont.".to_string())
        } else {
            Err(err)
        }
    } else {
        Err("Could not open that MIDI output.".to_string())
    }
}

fn ensure_device(g: &mut State) -> bool {
    if g.device_index == 0 {
        if g.out != 0 && !close_device(g) {
            return false;
        }
        return synth::start();
    }
    synth::deactivate();
    if g.out != 0 {
        return true;
    }
    let id = if g.device_index == 1 { MIDI_MAPPER } else { g.device_index - 2 };
    let mut out: HMIDIOUT = std::ptr::null_mut();
    if unsafe { midiOutOpen(&mut out, id, 0, 0, CALLBACK_NULL) } != MMSYSERR_NOERROR {
        g.out = 0;
        return false;
    }
    g.out = out as usize;
    true
}

fn loop_restart(g: &mut State) {
    send_tracked_offs(g, true);
    reset_channels(g, false);
    g.index = 0;
    g.anchor_qpc = qpc_now(g.qpc_freq);
    g.anchor_elapsed = opening_skip_us(g);
    g.pause_elapsed_us = 0;
}

fn end_song(g: &mut State) {
    send_tracked_offs(g, true);
    reset_channels(g, true);
    g.playing = false;
    g.paused = false;
    g.index = 0;
    g.pause_elapsed_us = 0;
    post_status(g);
}

fn post_status(g: &State) {
    if g.notify != 0 {
        unsafe { PostMessageW(g.notify as HWND, WM_MIDI_STATUS, 0, 0) };
    }
}

fn stop_locked(g: &mut State) {
    g.playing = false;
    g.paused = false;
    g.index = 0;
    g.pause_elapsed_us = 0;
    send_tracked_offs(g, true);
    reset_channels(g, true);
}

fn song_loaded(g: &State) -> bool {
    g.song.as_ref().map(|s| !s.events.is_empty()).unwrap_or(false)
}

fn snap_speed(percent: i32) -> i32 {
    SPEEDS.into_iter().min_by_key(|speed| percent.abs_diff(*speed)).unwrap_or(100)
}

fn capped_devs() -> u32 {
    let n = unsafe { midiOutGetNumDevs() };
    if n > 30 {
        30
    } else {
        n
    }
}

fn leaf_wide(path: &Path) -> Vec<u16> {
    path.file_name().unwrap_or(path.as_os_str()).encode_wide().collect()
}

fn ends_with_ascii_ignore(text: &[u16], suffix: &[u16]) -> bool {
    if text.len() < suffix.len() {
        return false;
    }
    text[text.len() - suffix.len()..]
        .iter()
        .zip(suffix)
        .all(|(a, b)| ascii_lower(*a) == ascii_lower(*b))
}

fn ascii_lower(c: u16) -> u16 {
    if (b'A' as u16..=b'Z' as u16).contains(&c) {
        c + 32
    } else {
        c
    }
}

fn push_str(out: &mut Vec<u16>, text: &str) {
    out.extend(text.encode_utf16());
}

fn message_box(owner: isize, text: &str) {
    wide::message_box(owner, text, MB_ICONERROR);
}

/// Write `bytes` to a sibling temp file, then replace `path`. On failure only the temp is removed.
pub fn write_replacing(path: &Path, bytes: &[u8]) -> bool {
    let tmp = temp_beside(path);
    let write_ok = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(&tmp)?;
        std::io::Write::write_all(&mut file, bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if write_ok.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    if replace_file(&tmp, path) {
        true
    } else {
        let _ = std::fs::remove_file(&tmp);
        false
    }
}

fn temp_beside(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or(path.as_os_str()).to_os_string();
    name.push(".stencil-tmp");
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.join(name),
        _ => PathBuf::from(name),
    }
}

fn replace_file(from: &Path, to: &Path) -> bool {
    let from_w = wide_nul_path(from);
    let to_w = wide_nul_path(to);
    unsafe { MoveFileExW(from_w.as_ptr(), to_w.as_ptr(), MOVEFILE_REPLACE_EXISTING) != 0 }
}

fn wide_nul_path(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::snap_speed;

    #[test]
    fn snap_picks_the_nearest_preset() {
        assert_eq!(snap_speed(104), 100);
        assert_eq!(snap_speed(105), 100);
        assert_eq!(snap_speed(106), 110);
        assert_eq!(snap_speed(1), 50);
        assert_eq!(snap_speed(1000), 200);
        assert_eq!(snap_speed(100), 100);
    }

    #[test]
    fn event_due_saturates_instead_of_overflowing() {
        assert_eq!(super::event_due(100, 500_000), 500_000);
        assert_eq!(super::event_due(50, 500_000), 1_000_000);
        assert_eq!(super::event_due(0, 500_000), 500_000);
        assert_eq!(super::event_due(100, u64::MAX), u64::MAX);
    }

    fn blank_state() -> super::State {
        super::State {
            song: None,
            out: 0,
            notify: 0,
            index: 0,
            anchor_qpc: 0,
            anchor_elapsed: 0,
            pause_elapsed_us: 0,
            playing: false,
            paused: false,
            loop_on: false,
            division: 480,
            speed: 100,
            device_index: 0,
            vel: [[0; 128]; 16],
            pending_off: [[false; 128]; 16],
            sustain: [0; 16],
            quit: false,
            hdr: unsafe { std::mem::zeroed() },
            sx: None,
            qpc_freq: 0,
            wake: 0,
            timer: 0,
            timer_period: false,
        }
    }

    #[test]
    fn resume_skips_notes_released_while_the_pedal_is_down() {
        let mut g = blank_state();
        super::note_gate(&mut g, 0xB0, 64, 127);
        super::note_gate(&mut g, 0x90, 60, 90);
        super::note_gate(&mut g, 0xB0, 123, 0);
        super::note_gate(&mut g, 0x90, 62, 70);
        assert_eq!(super::resume_velocity(&g, 0, 60), 0);
        assert_eq!(super::resume_velocity(&g, 0, 62), 70);
    }

    #[test]
    fn short_message_keeps_data_bytes_in_seven_bits() {
        assert_eq!(super::short_message(0x90, 60, 100), 0x90 | (60 << 8) | (100 << 16));
        assert_eq!(super::short_message(0x90, 0x80 | 60, 0xFF), 0x90 | (60 << 8) | (0x7F << 16));
        assert_eq!(super::short_message(0xC0, 0x80 | 4, 99), 0xC0 | (4 << 8));
    }

    #[test]
    fn all_sound_off_clears_the_note_map() {
        let mut g = blank_state();
        super::note_gate(&mut g, 0x90, 60, 100);
        super::note_gate(&mut g, 0xB0, 64, 127);
        super::note_gate(&mut g, 0xB0, 120, 0);
        assert_eq!(g.vel[0][60], 0);
        assert!(!g.pending_off[0][60]);
        assert_eq!(g.sustain[0], 127);
    }

    #[test]
    fn all_notes_off_clears_when_the_pedal_is_up() {
        let mut g = blank_state();
        super::note_gate(&mut g, 0x90, 60, 80);
        super::note_gate(&mut g, 0xB0, 123, 0);
        assert_eq!(g.vel[0][60], 0);
        assert!(!g.pending_off[0][60]);
    }

    #[test]
    fn all_notes_off_holds_until_the_pedal_lifts() {
        let mut g = blank_state();
        super::note_gate(&mut g, 0xB0, 64, 127);
        super::note_gate(&mut g, 0x90, 60, 90);
        super::note_gate(&mut g, 0xB0, 123, 0);
        assert_eq!(g.vel[0][60], 90);
        assert!(g.pending_off[0][60]);
        super::note_gate(&mut g, 0x90, 62, 70);
        assert_eq!(g.vel[0][62], 70);
        assert!(!g.pending_off[0][62]);
        super::note_gate(&mut g, 0xB0, 64, 0);
        assert_eq!(g.vel[0][60], 0);
        assert_eq!(g.vel[0][62], 70);
        assert!(!g.pending_off[0][60]);
    }

    #[test]
    fn anchor_keeps_elapsed_past_uptime() {
        assert_eq!(super::anchored_elapsed(720_000_000, 600_000_000, 600_000_000), 720_000_000);
        assert_eq!(super::anchored_elapsed(10, 100, 150), 60);
    }

    #[test]
    fn write_replacing_swaps_in_the_finished_file() {
        let dir = std::env::temp_dir().join(format!("stencil-music-replace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("song.mid");
        std::fs::write(&path, b"old").unwrap();
        assert!(super::write_replacing(&path, b"new"));
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert!(!dir.join("song.mid.stencil-tmp").exists());
        let fresh = dir.join("fresh.ans");
        assert!(super::write_replacing(&fresh, b"score"));
        assert_eq!(std::fs::read(&fresh).unwrap(), b"score");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
