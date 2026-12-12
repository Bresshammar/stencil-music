//! Standard MIDI File format 0 and 1: parse, timing, save, and the score.
//!
//! A VLQ byte in the range 0xF8-0xFE is a delta, not a real-time message.
//! Real-time bytes are consumed only after a delta is complete. A status byte
//! where a channel data byte belongs starts the next event. SMPTE division
//! −29 is 29.97 fps (30000/1001). The 2 ms note air is playback timing
//! (`play_us`) and is not written back to a file.

use crate::screen::{rgb, Screen};

const NOTE_AIR_US: u64 = 2000;
const MAX_EVENTS: usize = 2_000_000;
const SCORE_W: u32 = 80;
const LABEL_W: u32 = 5;
const DATA_W: u32 = SCORE_W - LABEL_W;
const MAX_SPANS: usize = 200_000;
const MAX_PIANO_ROWS: i32 = 48;

#[derive(Debug)]
pub(crate) struct Event {
    pub abs_tick: u32,
    pub abs_ms: u32,
    pub abs_us: u64,
    pub play_us: u64,
    pub tempo_us: u32,
    pub seq: u32,
    pub sysex: Option<Vec<u8>>,
    pub track: u16,
    pub status: u8,
    pub data1: u8,
    pub data2: u8,
}

impl Event {
    fn new(abs_tick: u32, seq: u32, track: u16, status: u8, data1: u8, data2: u8) -> Self {
        Self {
            abs_tick,
            abs_ms: 0,
            abs_us: 0,
            play_us: 0,
            tempo_us: 0,
            seq,
            sysex: None,
            track,
            status,
            data1,
            data2,
        }
    }

    /// Score and save ignore SysEx bytes. Copy the fields and leave the
    /// buffer where it is instead of cloning it and throwing the copy away.
    pub(crate) fn light(&self) -> Self {
        Self {
            abs_tick: self.abs_tick,
            abs_ms: self.abs_ms,
            abs_us: self.abs_us,
            play_us: self.play_us,
            tempo_us: self.tempo_us,
            seq: self.seq,
            sysex: None,
            track: self.track,
            status: self.status,
            data1: self.data1,
            data2: self.data2,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Song {
    pub events: Vec<Event>,
    pub order: Vec<u32>,
    pub name: Vec<u16>,
    pub division: u16,
    pub time_num: u8,
    pub time_den_pow: u8,
    cap: usize,
}

impl Song {
    fn empty() -> Self {
        Self {
            events: Vec::new(),
            order: Vec::new(),
            name: Vec::new(),
            division: 0,
            time_num: 0,
            time_den_pow: 0,
            cap: 0,
        }
    }

    /// Events and the file name, with SysEx buffers dropped so a snapshot
    /// does not alias memory the player still owns.
    pub(crate) fn light_copy(&self) -> Self {
        Self {
            events: self.events.iter().map(Event::light).collect(),
            order: Vec::new(),
            name: self.name.clone(),
            division: self.division,
            time_num: self.time_num,
            time_den_pow: self.time_den_pow,
            cap: self.cap,
        }
    }
}

pub(crate) fn decode_division(division: u16) -> (bool, i32, i32, u16) {
    if division & 0x8000 != 0 {
        let hi = ((division >> 8) & 0xFF) as u8 as i8;
        let mut fps = hi as i32;
        if fps < 0 {
            fps = -fps;
        }
        if fps == 0 {
            fps = 25;
        }
        let tpf = if division & 0xFF != 0 {
            (division & 0xFF) as i32
        } else {
            40
        };
        (true, fps, tpf, 480)
    } else {
        (false, 0, 0, if division == 0 { 480 } else { division })
    }
}

/// Frame rate as numerator/denominator, plus ticks per frame.
/// SMPTE −29 is drop-frame 29.97 (30000/1001), not 29.
fn smpte_rate(division: u16) -> (u64, u64, u64) {
    let (_smpte, fps, tpf, _) = decode_division(division);
    let tpf = tpf as u64;
    if fps == 29 {
        (30_000, 1001, tpf)
    } else {
        (fps.max(1) as u64, 1, tpf)
    }
}

fn smpte_delta_us(division: u16, ticks: u32) -> u64 {
    let (num, den, tpf) = smpte_rate(division);
    if num == 0 || den == 0 || tpf == 0 {
        return 0;
    }
    let us = (ticks as u128) * 1_000_000 * (den as u128) / ((num as u128) * (tpf as u128));
    u64::try_from(us).unwrap_or(u64::MAX)
}

pub(crate) fn parse_smf(data: &[u8]) -> Result<Song, &'static str> {
    if data.len() < 14 || &data[0..4] != b"MThd" {
        return Err("Not a standard MIDI file.");
    }
    let hdr_len = u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize;
    if hdr_len < 6 || 8 + hdr_len > data.len() {
        return Err("Truncated MIDI header.");
    }
    let format = u16::from_be_bytes([data[8], data[9]]);
    let ntrks = u16::from_be_bytes([data[10], data[11]]);
    let division = u16::from_be_bytes([data[12], data[13]]);
    if format > 1 {
        return Err("MIDI format 2 is not supported.");
    }
    let mut song = Song::empty();
    song.division = if division & 0x8000 != 0 {
        division
    } else if division == 0 {
        480
    } else {
        division
    };
    let mut p = 8 + hdr_len;
    for t in 0..ntrks {
        if p + 8 > data.len() || &data[p..p + 4] != b"MTrk" {
            return Err("Missing MIDI track chunk.");
        }
        let mut track_len = u32::from_be_bytes([data[p + 4], data[p + 5], data[p + 6], data[p + 7]]) as usize;
        p += 8;
        if p + track_len > data.len() {
            if p >= data.len() {
                return Err("Truncated MIDI track.");
            }
            track_len = data.len() - p;
        }
        if let Err(err) = parse_track(&data[p..p + track_len], &mut song, t) {
            return Err(err);
        }
        p += track_len;
    }
    if song.events.is_empty() {
        return Err("MIDI file has no playable events.");
    }
    song.events.sort_by(|a, b| {
        a.abs_tick
            .cmp(&b.abs_tick)
            .then(tempo_rank(a).cmp(&tempo_rank(b)))
            .then(a.seq.cmp(&b.seq))
    });
    order_same_tick_gates(&mut song);
    assign_times(&mut song, division);
    separate_short_notes(&mut song);
    build_play_order(&mut song);
    Ok(song)
}

fn tempo_rank(e: &Event) -> u8 {
    if e.status == 0xFF {
        0
    } else {
        1
    }
}

fn read_vlq(data: &[u8], i: &mut usize) -> Option<u32> {
    let mut v = 0u32;
    for _ in 0..5 {
        if *i >= data.len() {
            return None;
        }
        let b = data[*i];
        *i += 1;
        // A fifth byte is required past 28 bits. Reject a value that cannot fit in u32.
        if v > u32::MAX >> 7 {
            return None;
        }
        v = (v << 7) | (b & 0x7F) as u32;
        if b & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

enum Pull {
    Byte(u8),
    /// A status byte is sitting at `i`. It was not consumed.
    Status,
    End,
}

/// The next channel data byte. Real-time bytes are skipped. A status byte is
/// left in place so the caller can start that event instead of storing it as data.
fn pull_data(data: &[u8], i: &mut usize) -> Pull {
    while *i < data.len() && (0xF8..=0xFE).contains(&data[*i]) {
        *i += 1;
    }
    if *i >= data.len() {
        return Pull::End;
    }
    let b = data[*i];
    if b >= 0x80 {
        return Pull::Status;
    }
    *i += 1;
    Pull::Byte(b)
}

fn next_event_cap(cap: usize) -> Result<usize, &'static str> {
    let grown = if cap == 0 { 4096 } else { cap.saturating_mul(2) };
    let next = grown.min(MAX_EVENTS);
    if next > cap {
        Ok(next)
    } else {
        Err("Out of memory reading the MIDI file.")
    }
}

fn add_event(song: &mut Song, abs_tick: u32, track: u16, status: u8, d1: u8, d2: u8) -> Result<(), &'static str> {
    if song.events.len() >= song.cap {
        let new_cap = next_event_cap(song.cap)?;
        song.events.reserve(new_cap - song.events.len());
        song.cap = new_cap;
    }
    let seq = song.events.len() as u32;
    song.events.push(Event::new(abs_tick, seq, track, status, d1, d2));
    Ok(())
}

fn add_sysex(song: &mut Song, abs_tick: u32, track: u16, data: &[u8]) -> Result<(), &'static str> {
    if data.is_empty() {
        return Ok(());
    }
    add_event(song, abs_tick, track, 0xF0, 0, 0)?;
    if let Some(ev) = song.events.last_mut() {
        ev.sysex = Some(data.to_vec());
    }
    Ok(())
}

fn sx_grow(buf: &mut Vec<u8>, add: &[u8]) -> bool {
    if add.is_empty() {
        return true;
    }
    if buf.len() > 0x100000 || add.len() > 0x100000 - buf.len() {
        return false;
    }
    buf.extend_from_slice(add);
    true
}

fn track_invalid() -> &'static str {
    "Invalid MIDI track data."
}

fn parse_track(data: &[u8], song: &mut Song, track_no: u16) -> Result<(), &'static str> {
    let end = data.len();
    let mut i = 0usize;
    let mut abs_tick = 0u32;
    let mut running = 0u8;
    let mut sx: Vec<u8> = Vec::new();
    let mut sx_tick = 0u32;
    let mut err: Option<&'static str> = None;
    // Set when a data byte turned out to be the next status. That event is
    // parsed with a zero delta instead of being stored as data.
    let mut held = false;

    while err.is_none() && i < end {
        if !held {
            let Some(delta) = read_vlq(data, &mut i) else {
                err = Some(track_invalid());
                break;
            };
            if delta > u32::MAX - abs_tick {
                err = Some(track_invalid());
                break;
            }
            abs_tick += delta;
            if i >= end {
                err = Some(track_invalid());
                break;
            }
        }
        held = false;
        let b = data[i];
        if (0xF8..=0xFE).contains(&b) {
            i += 1;
            continue;
        } else if b == 0xFF {
            i += 1;
            if i >= end {
                err = Some(track_invalid());
                break;
            }
            let typ = data[i];
            i += 1;
            let Some(len) = read_vlq(data, &mut i) else {
                err = Some(track_invalid());
                break;
            };
            if len as usize > end - i {
                err = Some(track_invalid());
                break;
            }
            if typ == 0x51 && len == 3 {
                let tempo = ((data[i] as u32) << 16) | ((data[i + 1] as u32) << 8) | data[i + 2] as u32;
                if let Err(e) = add_event(song, abs_tick, track_no, 0xFF, 0x51, 0) {
                    err = Some(e);
                    break;
                }
                if let Some(ev) = song.events.last_mut() {
                    ev.tempo_us = tempo;
                }
            } else if typ == 0x58 && len >= 2 && song.time_num == 0 {
                song.time_num = data[i];
                song.time_den_pow = data[i + 1];
            } else if typ == 0x2F {
                if let Err(e) = add_event(song, abs_tick, track_no, 0x00, 0, 0) {
                    err = Some(e);
                }
                break;
            }
            if typ != 0x2F {
                i += len as usize;
            }
            running = 0;
        } else if b == 0xF0 || b == 0xF7 {
            i += 1;
            running = 0;
            let Some(len) = read_vlq(data, &mut i) else {
                err = Some(track_invalid());
                break;
            };
            if len as usize > end - i {
                err = Some(track_invalid());
                break;
            }
            if b == 0xF0 {
                if !sx.is_empty() {
                    if !sx.contains(&0xF7) && !sx_grow(&mut sx, &[0xF7]) {
                        err = Some(track_invalid());
                        break;
                    }
                    if let Err(e) = add_sysex(song, sx_tick, track_no, &sx) {
                        err = Some(e);
                        break;
                    }
                    sx.clear();
                }
                if !sx_grow(&mut sx, &[0xF0]) {
                    err = Some(track_invalid());
                    break;
                }
            } else if sx.is_empty() && (len == 0 || data[i] != 0xF0) {
                i += len as usize;
                continue;
            }
            // Stamp the packet that is kept. A finished message uses the packet
            // that carried F7, and an unfinished one uses the last packet.
            sx_tick = abs_tick;
            let packet = len as usize;
            if packet > 0 {
                let room = 0x100000usize.saturating_sub(sx.len());
                if room > 0 {
                    sx.reserve(packet.min(room));
                }
            }
            for k in 0..packet {
                let d = data[i + k];
                if (0xF8..=0xFE).contains(&d) {
                    continue;
                }
                if !sx_grow(&mut sx, &[d]) {
                    err = Some(track_invalid());
                    break;
                }
            }
            if err.is_some() {
                break;
            }
            i += len as usize;
            if !sx.is_empty() && sx.contains(&0xF7) {
                if let Err(e) = add_sysex(song, sx_tick, track_no, &sx) {
                    err = Some(e);
                    break;
                }
                sx.clear();
            }
        } else if (0xF1..=0xF6).contains(&b) {
            i += 1;
            running = 0;
            if b == 0xF1 || b == 0xF3 {
                if i >= end {
                    err = Some(track_invalid());
                    break;
                }
                i += 1;
            } else if b == 0xF2 {
                if i + 2 > end {
                    err = Some(track_invalid());
                    break;
                }
                i += 2;
            }
        } else {
            let status = if b & 0x80 != 0 {
                running = b;
                i += 1;
                b
            } else if running & 0x80 == 0 {
                err = Some(track_invalid());
                break;
            } else {
                running
            };
            let cmd = status & 0xF0;
            let need = match cmd {
                0xC0 | 0xD0 => 1,
                0x80 | 0x90 | 0xA0 | 0xB0 | 0xE0 => 2,
                _ => {
                    err = Some(track_invalid());
                    break;
                }
            };
            let d1 = match pull_data(data, &mut i) {
                Pull::Byte(b) => b,
                Pull::Status => {
                    held = true;
                    continue;
                }
                Pull::End => {
                    err = Some(track_invalid());
                    break;
                }
            };
            let d2 = if need == 2 {
                match pull_data(data, &mut i) {
                    Pull::Byte(b) => b,
                    Pull::Status => {
                        held = true;
                        continue;
                    }
                    Pull::End => {
                        err = Some(track_invalid());
                        break;
                    }
                }
            } else {
                0
            };
            if let Err(e) = add_event(song, abs_tick, track_no, status, d1, d2) {
                err = Some(e);
                break;
            }
        }
    }

    if err.is_none() && !sx.is_empty() {
        if !sx.contains(&0xF7) && !sx_grow(&mut sx, &[0xF7]) {
            err = Some(track_invalid());
        }
        if err.is_none() {
            if let Err(e) = add_sysex(song, sx_tick, track_no, &sx) {
                err = Some(e);
            }
        }
    }
    match err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

fn is_note_on(e: &Event) -> bool {
    e.status >= 0x80 && e.data1 < 128 && e.status & 0xF0 == 0x90 && e.data2 > 0
}

/// Musical time of the earliest sounding note-on. Zero when the file has none.
pub(crate) fn first_note_us(song: &Song) -> u64 {
    song.events.iter().filter(|e| is_note_on(e)).map(|e| e.play_us).min().unwrap_or(0)
}

fn is_note_off(e: &Event) -> bool {
    if e.status < 0x80 || e.data1 >= 128 {
        return false;
    }
    let cmd = e.status & 0xF0;
    cmd == 0x80 || (cmd == 0x90 && e.data2 == 0)
}

fn apply_note_gate(active: &mut [[u8; 128]; 16], e: &Event) {
    if !is_note_on(e) && !is_note_off(e) {
        return;
    }
    let ch = (e.status & 0x0F) as usize;
    let note = e.data1 as usize;
    if e.status & 0xF0 == 0x90 && e.data2 > 0 {
        active[ch][note] = 1;
    } else {
        active[ch][note] = 0;
    }
}

fn same_track_bit(seen: &[(u16, [u128; 16])], track: u16, ch: usize, note: u8) -> bool {
    let bit = 1u128 << note;
    seen.iter().any(|(tr, bits)| *tr == track && bits[ch] & bit != 0)
}

fn mark_same_track(seen: &mut Vec<(u16, [u128; 16])>, track: u16, ch: usize, note: u8) {
    let bit = 1u128 << note;
    if let Some((_, bits)) = seen.iter_mut().find(|(tr, _)| *tr == track) {
        bits[ch] |= bit;
    } else {
        let mut bits = [0u128; 16];
        bits[ch] |= bit;
        seen.push((track, bits));
    }
}

fn order_same_tick_gates(song: &mut Song) {
    if song.events.len() < 2 {
        return;
    }
    let n = song.events.len();
    let mut active = [[0u8; 128]; 16];
    let mut seen: Vec<(u16, [u128; 16])> = Vec::new();
    let mut is_move: Vec<u8> = Vec::new();
    let mut scratch: Vec<Event> = Vec::new();
    let mut i = 0usize;
    while i < n {
        let mut j = i + 1;
        while j < n && song.events[j].abs_tick == song.events[i].abs_tick {
            j += 1;
        }
        let mut c = i;
        while c < j && song.events[c].status == 0xFF {
            c += 1;
        }
        let glen = j - c;
        // A tick with no release has nothing to move. Copying the note map
        // there only repeats the previous tick's state.
        if (c..j).any(|k| is_note_off(&song.events[k])) {
            is_move.clear();
            is_move.resize(glen, 0);
            seen.clear();
            let mut release = active;
            let mut moves = 0usize;
            for k in c..j {
                let e = &song.events[k];
                if is_note_off(e) {
                    let ch = (e.status & 0x0F) as usize;
                    if release[ch][e.data1 as usize] != 0 && !same_track_bit(&seen, e.track, ch, e.data1) {
                        is_move[k - c] = 1;
                        release[ch][e.data1 as usize] = 0;
                        moves += 1;
                    }
                } else if is_note_on(e) {
                    mark_same_track(&mut seen, e.track, (e.status & 0x0F) as usize, e.data1);
                }
            }
            // Rewrite a tick only when a release has to move.
            if moves > 0 {
                scratch.clear();
                for k in c..j {
                    if is_move[k - c] != 0 {
                        scratch.push(std::mem::replace(&mut song.events[k], Event::new(0, 0, 0, 0, 0, 0)));
                    }
                }
                for k in c..j {
                    if is_move[k - c] == 0 {
                        scratch.push(std::mem::replace(&mut song.events[k], Event::new(0, 0, 0, 0, 0, 0)));
                    }
                }
                for (off, ev) in scratch.drain(..).enumerate() {
                    song.events[c + off] = ev;
                }
            }
        }
        for k in c..j {
            apply_note_gate(&mut active, &song.events[k]);
        }
        i = j;
    }
}

fn assign_times(song: &mut Song, division: u16) {
    let (smpte, _fps, _tpf, ppq) = decode_division(division);
    let mut last_tick = 0u32;
    let mut tempo = 500_000u32;
    let mut abs_us = 0u64;
    for ev in &mut song.events {
        let dt = ev.abs_tick.saturating_sub(last_tick);
        last_tick = ev.abs_tick;
        let step = if smpte {
            smpte_delta_us(division, dt)
        } else {
            let ppq = if ppq == 0 { 480u128 } else { ppq as u128 };
            let us = (dt as u128).saturating_mul(tempo as u128) / ppq;
            u64::try_from(us).unwrap_or(u64::MAX)
        };
        abs_us = abs_us.saturating_add(step);
        if ev.status == 0xFF && ev.data1 == 0x51 {
            tempo = ev.tempo_us;
            if tempo == 0 {
                tempo = 500_000;
            }
        }
        ev.abs_us = abs_us;
        ev.play_us = abs_us;
        ev.abs_ms = (abs_us / 1000).min(u32::MAX as u64) as u32;
    }
}

fn separate_short_notes(song: &mut Song) {
    // Note-on times only move forward, so one backward pass records the next
    // attack on each key.
    let len = song.events.len();
    let mut upcoming = [[u64::MAX; 128]; 16];
    let mut next_on = vec![u64::MAX; len];
    for i in (0..len).rev() {
        let status = song.events[i].status;
        let data1 = song.events[i].data1;
        let data2 = song.events[i].data2;
        if status < 0x80 || data1 >= 128 {
            continue;
        }
        let cmd = status & 0xF0;
        let c = (status & 0x0F) as usize;
        let n = data1 as usize;
        if cmd == 0x90 && data2 > 0 {
            upcoming[c][n] = song.events[i].play_us;
        } else if cmd == 0x80 || (cmd == 0x90 && data2 == 0) {
            next_on[i] = upcoming[c][n];
        }
    }
    let mut on_us = [[u64::MAX; 128]; 16];
    for i in 0..len {
        let status = song.events[i].status;
        let data1 = song.events[i].data1;
        let data2 = song.events[i].data2;
        let play_us = song.events[i].play_us;
        if status < 0x80 || data1 >= 128 {
            continue;
        }
        let cmd = status & 0xF0;
        let c = (status & 0x0F) as usize;
        let n = data1 as usize;
        if cmd == 0x90 && data2 > 0 {
            on_us[c][n] = play_us;
        } else if cmd == 0x80 || (cmd == 0x90 && data2 == 0) {
            let start = on_us[c][n];
            let limit = start.saturating_add(NOTE_AIR_US);
            if start != u64::MAX && play_us >= start && play_us < limit {
                let next = next_on[i];
                song.events[i].play_us = if next == u64::MAX || next > limit {
                    limit
                } else if next > start && next > play_us {
                    next - 1
                } else {
                    play_us
                };
            }
            on_us[c][n] = u64::MAX;
        }
    }
}

fn build_play_order(song: &mut Song) {
    let mut order: Vec<u32> = (0..song.events.len() as u32).collect();
    let events = &song.events;
    // Tie-break on array position, not seq. order_same_tick_gates has already
    // moved a sounding note's release ahead of another track's note-on. seq is
    // still the original parse order, and sorting by it would undo that move.
    order.sort_by(|&a, &b| {
        let ea = &events[a as usize];
        let eb = &events[b as usize];
        ea.play_us
            .cmp(&eb.play_us)
            .then(tempo_rank(ea).cmp(&tempo_rank(eb)))
            .then(a.cmp(&b))
    });
    song.order = order;
}

/// A `u32` VLQ is up to five bytes. Packing into a `u32` would drop the top bits.
fn push_vlq(out: &mut Vec<u8>, mut v: u32) {
    let mut buf = [0u8; 5];
    let mut n = 0usize;
    buf[n] = (v & 0x7F) as u8;
    n += 1;
    v >>= 7;
    while v != 0 {
        buf[n] = ((v & 0x7F) as u8) | 0x80;
        n += 1;
        v >>= 7;
    }
    while n > 0 {
        n -= 1;
        out.push(buf[n]);
    }
}

fn scaled_tempo(tempo_us: u32, speed: i32) -> u32 {
    let tempo_us = if tempo_us == 0 { 500_000 } else { tempo_us };
    let speed = if speed <= 0 { 100 } else { speed };
    let mut t = (tempo_us as u64) * 100 / speed as u64;
    if t < 1 {
        t = 1;
    }
    if t > 0x00FF_FFFF {
        t = 0x00FF_FFFF;
    }
    t as u32
}

fn save_tick(division: u16, abs_tick: u32) -> u32 {
    let (smpte, _, _, _) = decode_division(division);
    if !smpte {
        return abs_tick;
    }
    let us = smpte_delta_us(division, abs_tick);
    let mut tick = us * 480 / 500_000;
    if tick > 0x0FFF_FFFF {
        tick = 0x0FFF_FFFF;
    }
    tick as u32
}

/// One format-0 track. SMPTE files are written as PPQ 480. SysEx is omitted.
/// Tempo meta events are scaled by `speed`. The first time signature is kept.
/// Note air is not applied.
pub(crate) fn save_bytes(song: &Song, division: u16, speed: i32) -> Vec<u8> {
    let division = if division == 0 { song.division } else { division };
    let smpte = division & 0x8000 != 0;
    let out_div = if smpte {
        480u16
    } else if division == 0 {
        480
    } else {
        division
    };
    let tempo_at_zero = song
        .events
        .iter()
        .any(|e| e.status == 0xFF && e.data1 == 0x51 && e.abs_tick == 0);
    let mut out = Vec::with_capacity(song.events.len() * 8 + 64);
    out.extend_from_slice(b"MThd");
    out.extend_from_slice(&6u32.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&out_div.to_be_bytes());
    out.extend_from_slice(b"MTrk");
    let len_at = out.len();
    out.extend_from_slice(&0u32.to_be_bytes());
    if smpte || !tempo_at_zero {
        let tempo = scaled_tempo(500_000, speed);
        push_vlq(&mut out, 0);
        out.extend_from_slice(&[0xFF, 0x51, 0x03, (tempo >> 16) as u8, (tempo >> 8) as u8, tempo as u8]);
    }
    if song.time_num != 0 {
        push_vlq(&mut out, 0);
        out.extend_from_slice(&[0xFF, 0x58, 0x04, song.time_num, song.time_den_pow, 24, 8]);
    }
    let mut last_tick = 0u32;
    let mut end_tick = 0u32;
    for ev in &song.events {
        if ev.status == 0x00 {
            let tick = save_tick(division, ev.abs_tick);
            if tick > end_tick {
                end_tick = tick;
            }
            continue;
        }
        if ev.status == 0xF0 {
            continue;
        }
        if ev.status == 0xFF && ev.data1 == 0x51 {
            if smpte {
                continue;
            }
            let mut tick = save_tick(division, ev.abs_tick);
            if tick < last_tick {
                tick = last_tick;
            }
            let dt = tick - last_tick;
            last_tick = tick;
            let tempo = scaled_tempo(ev.tempo_us, speed);
            push_vlq(&mut out, dt);
            out.extend_from_slice(&[0xFF, 0x51, 0x03, (tempo >> 16) as u8, (tempo >> 8) as u8, tempo as u8]);
            continue;
        }
        if ev.status < 0x80 || ev.status > 0xEF {
            continue;
        }
        let mut tick = save_tick(division, ev.abs_tick);
        if tick < last_tick {
            tick = last_tick;
        }
        let dt = tick - last_tick;
        last_tick = tick;
        push_vlq(&mut out, dt);
        out.push(ev.status);
        out.push(ev.data1);
        if ev.status & 0xF0 != 0xC0 && ev.status & 0xF0 != 0xD0 {
            out.push(ev.data2);
        }
    }
    if end_tick < last_tick {
        end_tick = last_tick;
    }
    push_vlq(&mut out, end_tick - last_tick);
    out.extend_from_slice(&[0xFF, 0x2F, 0x00]);
    let track_len = (out.len() - (len_at + 4)) as u32;
    out[len_at..len_at + 4].copy_from_slice(&track_len.to_be_bytes());
    out
}

const BLACK: u32 = rgb(0, 0, 0);
const SILVER: u32 = rgb(192, 192, 192);
const GRAY: u32 = rgb(128, 128, 128);
const YELLOW: u32 = rgb(255, 255, 0);
const CYAN: u32 = rgb(0, 255, 255);
const WHITE: u32 = rgb(255, 255, 255);

/// One 32-bit color for each MIDI channel. Channel 10 is drums.
const CH_COLOR: [u32; 16] = [
    rgb(255, 72, 72),
    rgb(255, 149, 48),
    rgb(245, 214, 61),
    rgb(126, 217, 87),
    rgb(48, 209, 158),
    rgb(56, 182, 255),
    rgb(124, 131, 255),
    rgb(194, 112, 255),
    rgb(255, 105, 180),
    rgb(255, 176, 64),
    rgb(168, 230, 72),
    rgb(64, 224, 224),
    rgb(96, 144, 255),
    rgb(216, 140, 255),
    rgb(255, 128, 128),
    rgb(232, 232, 232),
];

const GM_NAME: [&str; 128] = [
    "Piano", "BrtPiano", "GndPiano", "HonkyTonk", "E.Piano1", "E.Piano2", "Harpsichd", "Clavinet",
    "Celesta", "Glockensp", "MusicBox", "Vibraphon", "Marimba", "Xylophon", "TubulBell", "Dulcimer",
    "DrawOrgan", "PercOrgan", "RockOrgan", "Ch.Organ", "ReedOrgan", "Accordion", "Harmonica", "TangoAcd",
    "NylonGtr", "SteelGtr", "JazzGtr", "CleanGtr", "MuteGtr", "Overdrive", "DistGtr", "GtrHarm",
    "AcouBass", "FingerBs", "PickBass", "Fretless", "SlapBass1", "SlapBass2", "SynthBs1", "SynthBs2",
    "Violin", "Viola", "Cello", "Contrabas", "TremStr", "Pizzicato", "Harp", "Timpani",
    "Strings", "SlowStr", "SynStr1", "SynStr2", "ChoirAah", "VoiceOoh", "SynVoice", "OrchHit",
    "Trumpet", "Trombone", "Tuba", "MuteTrp", "FrenchHrn", "Brass", "SynBrass1", "SynBrass2",
    "SopranoSx", "AltoSax", "TenorSax", "BariSax", "Oboe", "EngHorn", "Bassoon", "Clarinet",
    "Piccolo", "Flute", "Recorder", "PanFlute", "Bottle", "Shakuhach", "Whistle", "Ocarina",
    "SquareLd", "SawLead", "Calliope", "ChiffLd", "Charang", "VoiceLd", "FifthsLd", "BassLead",
    "NewAgePd", "WarmPad", "PolySynth", "ChoirPad", "BowedPad", "Metallic", "HaloPad", "SweepPad",
    "Rain", "Soundtrack", "Crystal", "Atmosphr", "Brightnes", "Goblins", "Echoes", "SciFi",
    "Sitar", "Banjo", "Shamisen", "Koto", "Kalimba", "Bagpipe", "Fiddle", "Shanai",
    "TinkleBl", "Agogo", "SteelDrum", "Woodblock", "Taiko", "MelTom", "SynDrum", "RevCymbal",
    "FretNoise", "Breath", "Seashore", "BirdTweet", "Telephone", "Helicopter", "Applause", "Gunshot",
];

struct NoteSpan {
    start_ms: u32,
    end_ms: u32,
    note: u8,
    ch: u8,
    vel: u8,
}

fn put(s: &mut Screen, r: u32, c: u32, ch: char, fg: u32, bg: u32) {
    if let Some(cell) = s.cell_mut(r, c) {
        cell.ch = ch;
        cell.fg = fg;
        cell.bg = bg;
    }
}

fn fill(s: &mut Screen, r: u32, c0: u32, c1: u32, ch: char, fg: u32, bg: u32) {
    let mut c = c0;
    while c < c1 && c < s.width {
        put(s, r, c, ch, fg, bg);
        c += 1;
    }
}

fn text_str(s: &mut Screen, r: u32, mut c: u32, str_bytes: &str, fg: u32, bg: u32) {
    for ch in str_bytes.chars() {
        if c >= s.width {
            break;
        }
        put(s, r, c, ch, fg, bg);
        c += 1;
    }
}

fn text_wide(s: &mut Screen, r: u32, mut c: u32, units: &[u16], fg: u32, bg: u32) {
    for unit in char::decode_utf16(units.iter().copied()) {
        if c >= s.width {
            break;
        }
        let ch = match unit {
            Ok('\0') => break,
            Ok(ch) => ch,
            Err(_) => ' ',
        };
        put(s, r, c, ch, fg, bg);
        c += 1;
    }
}

fn inst_item(ch: usize, program: u8) -> String {
    let shown = ch + 1;
    let prog = if program < 128 { program as usize } else { 0 };
    if ch == 9 {
        format!("{shown} Drums")
    } else {
        format!("{shown} {}", GM_NAME[prog])
    }
}

fn division_text(division: u16) -> String {
    if division & 0x8000 != 0 {
        let (num, den, _) = smpte_rate(division);
        if den != 1 {
            "SMPTE 29.97fps".to_string()
        } else {
            format!("SMPTE {num}fps")
        }
    } else {
        let ppq = if division == 0 { 480 } else { division };
        format!("PPQ {ppq}")
    }
}

fn count_inst_rows(used: &[bool; 16], program: &[u8; 16]) -> i32 {
    let mut col = 2u32;
    let mut rows = 1i32;
    let mut placed = false;
    for ch in 0..16 {
        if !used[ch] {
            continue;
        }
        let item = inst_item(ch, program[ch]);
        let need = item.len() as u32;
        if placed && col + 1 + need >= SCORE_W - 1 {
            rows += 1;
            col = 2;
            placed = false;
        }
        if placed {
            col += 1;
        }
        col += need;
        placed = true;
    }
    rows
}

fn box_row(s: &mut Screen, r: u32, left: char, fill_ch: char, right: char, fg: u32) {
    put(s, r, 0, left, fg, BLACK);
    fill(s, r, 1, SCORE_W - 1, fill_ch, fg, BLACK);
    put(s, r, SCORE_W - 1, right, fg, BLACK);
}

fn fmt_clock(ms: u32) -> String {
    let sec = ms / 1000;
    let min = sec / 60;
    format!("{min}:{:02}", sec % 60)
}

fn note_label(note: u8) -> String {
    const NAMES: [&str; 12] = ["C-", "C#", "D-", "D#", "E-", "F-", "F#", "G-", "G#", "A-", "A#", "B-"];
    let oct = note as i32 / 12 - 1;
    format!("{}{oct}", NAMES[(note % 12) as usize])
}

fn shade(vel: u8) -> char {
    if vel >= 96 {
        '\u{2588}'
    } else if vel >= 64 {
        '\u{2593}'
    } else if vel >= 32 {
        '\u{2592}'
    } else {
        '\u{2591}'
    }
}

fn time_bucket(ms: u32, dur_ms: u32) -> u32 {
    if dur_ms == 0 {
        return 0;
    }
    let mut b = (ms as u64 * DATA_W as u64 / dur_ms as u64) as u32;
    if b >= DATA_W {
        b = DATA_W - 1;
    }
    b
}

fn draw_ruler(s: &mut Screen, row: u32, dur_ms: u32) {
    fill(s, row, 0, LABEL_W, ' ', GRAY, BLACK);
    fill(s, row, LABEL_W, SCORE_W, '\u{2500}', GRAY, BLACK);
    for i in 0..5 {
        let ms = (dur_ms as u64 * i / 4) as u32;
        let mut col = LABEL_W + ((DATA_W - 1) as u64 * i / 4) as u32;
        let t = fmt_clock(ms);
        let n = t.chars().count() as u32;
        if i == 4 && col + n > SCORE_W {
            col = SCORE_W - n;
        }
        text_str(s, row, col, &t, SILVER, BLACK);
    }
}

struct Collected {
    spans: Vec<NoteSpan>,
    dur_ms: u32,
    program: [u8; 16],
    used: [bool; 16],
    bpm_lo: u32,
    bpm_hi: u32,
}

fn collect_spans(song: &Song) -> Collected {
    let mut program = [0xFFu8; 16];
    let mut used = [false; 16];
    let mut active = [[u32::MAX; 128]; 16];
    let mut spans: Vec<NoteSpan> = Vec::new();
    let mut last_ms = 0u32;
    let mut tempo_lo = 0u32;
    let mut tempo_hi = 0u32;
    for ev in &song.events {
        if ev.abs_ms > last_ms {
            last_ms = ev.abs_ms;
        }
        let cmd = ev.status & 0xF0;
        let ch = (ev.status & 0x0F) as usize;
        if ev.status == 0xFF && ev.data1 == 0x51 && ev.tempo_us != 0 {
            if tempo_lo == 0 || ev.tempo_us > tempo_lo {
                tempo_lo = ev.tempo_us;
            }
            if tempo_hi == 0 || ev.tempo_us < tempo_hi {
                tempo_hi = ev.tempo_us;
            }
        } else if cmd == 0xC0 {
            program[ch] = ev.data1 & 127;
            used[ch] = true;
        } else if cmd == 0x90 || cmd == 0x80 {
            let note = ev.data1;
            let vel = ev.data2;
            if note > 127 {
                continue;
            }
            used[ch] = true;
            let on = cmd == 0x90 && vel > 0;
            if on {
                let slot = active[ch][note as usize];
                if slot != u32::MAX && (slot as usize) < spans.len() {
                    let span = &mut spans[slot as usize];
                    if span.end_ms == u32::MAX {
                        span.end_ms = ev.abs_ms;
                    }
                }
                if spans.len() < MAX_SPANS {
                    active[ch][note as usize] = spans.len() as u32;
                    spans.push(NoteSpan {
                        start_ms: ev.abs_ms,
                        end_ms: u32::MAX,
                        note,
                        ch: ch as u8,
                        vel,
                    });
                }
            } else {
                let slot = active[ch][note as usize];
                if slot != u32::MAX && (slot as usize) < spans.len() {
                    let span = &mut spans[slot as usize];
                    if span.end_ms == u32::MAX {
                        span.end_ms = ev.abs_ms;
                    }
                    active[ch][note as usize] = u32::MAX;
                }
            }
        }
    }
    if last_ms == 0 {
        last_ms = 1;
    }
    for span in &mut spans {
        if span.end_ms == u32::MAX || span.end_ms < span.start_ms {
            span.end_ms = last_ms;
        }
    }
    if tempo_hi == 0 {
        tempo_hi = 500_000;
    }
    if tempo_lo == 0 {
        tempo_lo = tempo_hi;
    }
    let mut bpm_hi = ((60_000_000u64 + tempo_hi as u64 / 2) / tempo_hi as u64) as u32;
    let mut bpm_lo = ((60_000_000u64 + tempo_lo as u64 / 2) / tempo_lo as u64) as u32;
    if bpm_lo == 0 {
        bpm_lo = 1;
    }
    if bpm_hi == 0 {
        bpm_hi = 1;
    }
    Collected {
        spans,
        dur_ms: last_ms,
        program,
        used,
        bpm_lo,
        bpm_hi,
    }
}

pub(crate) fn build_score(song: &Song) -> Option<Screen> {
    if song.events.is_empty() {
        return None;
    }
    let collected = collect_spans(song);
    let mut ch_count = 0i32;
    for ch in 0..16 {
        if collected.used[ch] {
            ch_count += 1;
        }
    }
    let mut ch_ink = [[0u8; DATA_W as usize]; 16];
    let mut note_ink = [[0u8; DATA_W as usize]; 128];
    let mut note_col = [[0u32; DATA_W as usize]; 128];
    for span in &collected.spans {
        let b0 = time_bucket(span.start_ms, collected.dur_ms) as usize;
        let mut b1 = time_bucket(span.end_ms, collected.dur_ms) as usize;
        let vel = if span.vel == 0 { 1 } else { span.vel };
        let col = CH_COLOR[(span.ch & 15) as usize];
        if b1 < b0 {
            b1 = b0;
        }
        for b in b0..=b1 {
            if b >= DATA_W as usize {
                break;
            }
            if vel > ch_ink[span.ch as usize][b] {
                ch_ink[span.ch as usize][b] = vel;
            }
            if span.ch != 9 && vel > note_ink[span.note as usize][b] {
                note_ink[span.note as usize][b] = vel;
                note_col[span.note as usize][b] = col;
            }
        }
    }
    let mut min_note = 127i32;
    let mut max_note = 0i32;
    let mut used_pitch = [false; 128];
    for n in 0..128 {
        for b in 0..DATA_W as usize {
            if note_ink[n][b] != 0 {
                used_pitch[n] = true;
                if (n as i32) < min_note {
                    min_note = n as i32;
                }
                if (n as i32) > max_note {
                    max_note = n as i32;
                }
                break;
            }
        }
    }
    let mut step = 1i32;
    let mut piano_rows = 0i32;
    if min_note <= max_note {
        let range = max_note - min_note + 1;
        if range > MAX_PIANO_ROWS {
            step = (range + MAX_PIANO_ROWS - 1) / MAX_PIANO_ROWS;
            piano_rows = (range + step - 1) / step;
        } else {
            step = 0;
            piano_rows = 0;
            for n in (min_note..=max_note).rev() {
                if used_pitch[n as usize] {
                    piano_rows += 1;
                }
            }
        }
    }
    let inst_rows = count_inst_rows(&collected.used, &collected.program);
    let mut height = 7 + inst_rows as u32;
    if ch_count != 0 {
        height += 1 + ch_count as u32 + 1 + 1;
    }
    if piano_rows != 0 {
        height += 1 + piano_rows as u32 + 1;
    }
    if height < 10 {
        height = 10;
    }
    let mut screen = Screen::new(SCORE_W, height)?;
    let mut y = 0u32;
    box_row(&mut screen, y, '\u{2554}', '\u{2550}', '\u{2557}', YELLOW);
    y += 1;
    box_row(&mut screen, y, '\u{2551}', ' ', '\u{2551}', YELLOW);
    text_str(&mut screen, y, 2, "STENCIL", CYAN, BLACK);
    text_str(&mut screen, y, 10, "MIDI SCORE", WHITE, BLACK);
    let clock = fmt_clock(collected.dur_ms);
    let clock_col = SCORE_W - 2 - clock.chars().count() as u32;
    text_str(&mut screen, y, clock_col, &clock, CYAN, BLACK);
    y += 1;
    box_row(&mut screen, y, '\u{2551}', ' ', '\u{2551}', YELLOW);
    if song.name.is_empty() {
        text_str(&mut screen, y, 2, "(untitled)", GRAY, BLACK);
    } else {
        text_wide(&mut screen, y, 2, &song.name, YELLOW, BLACK);
    }
    y += 1;
    box_row(&mut screen, y, '\u{2560}', '\u{2550}', '\u{2563}', YELLOW);
    y += 1;
    box_row(&mut screen, y, '\u{2551}', ' ', '\u{2551}', YELLOW);
    let den = if song.time_num != 0 && song.time_den_pow < 16 {
        1u32 << song.time_den_pow
    } else {
        4
    };
    let div_text = division_text(song.division);
    let time_num = if song.time_num == 0 { 4 } else { song.time_num };
    let stats = if collected.bpm_lo == collected.bpm_hi {
        format!(
            "{} BPM   {}/{}   {}   {} notes   {} ch",
            collected.bpm_hi,
            time_num,
            den,
            div_text,
            collected.spans.len(),
            ch_count
        )
    } else {
        format!(
            "{}-{} BPM   {}/{}   {}   {} notes   {} ch",
            collected.bpm_lo,
            collected.bpm_hi,
            time_num,
            den,
            div_text,
            collected.spans.len(),
            ch_count
        )
    };
    text_str(&mut screen, y, 2, &stats, SILVER, BLACK);
    y += 1;
    let mut col = 2u32;
    let mut placed = false;
    box_row(&mut screen, y, '\u{2551}', ' ', '\u{2551}', YELLOW);
    for ch in 0..16 {
        if !collected.used[ch] {
            continue;
        }
        let item = inst_item(ch, collected.program[ch]);
        let need = item.len() as u32;
        if placed && col + 1 + need >= SCORE_W - 1 {
            y += 1;
            box_row(&mut screen, y, '\u{2551}', ' ', '\u{2551}', YELLOW);
            col = 2;
            placed = false;
        }
        if placed {
            col += 1;
        }
        text_str(&mut screen, y, col, &item, CH_COLOR[ch], BLACK);
        col += need;
        placed = true;
    }
    y += 1;
    box_row(&mut screen, y, '\u{255A}', '\u{2550}', '\u{255D}', YELLOW);
    y += 1;
    y += 1;
    if ch_count != 0 {
        text_str(&mut screen, y, 1, "CHANNELS", WHITE, BLACK);
        y += 1;
        for ch in 0..16 {
            if !collected.used[ch] {
                continue;
            }
            let lab = format!("{:>2}", ch + 1);
            text_str(&mut screen, y, 1, &lab, CH_COLOR[ch], BLACK);
            for b in 0..DATA_W {
                let vel = ch_ink[ch][b as usize];
                let chs = if vel == 0 { ' ' } else { shade(vel) };
                put(
                    &mut screen,
                    y,
                    LABEL_W + b,
                    chs,
                    if vel == 0 { GRAY } else { CH_COLOR[ch] },
                    BLACK,
                );
            }
            y += 1;
        }
        draw_ruler(&mut screen, y, collected.dur_ms);
        y += 1;
        y += 1;
    }
    if piano_rows != 0 && min_note <= max_note {
        text_str(&mut screen, y, 1, "PIANO", WHITE, BLACK);
        y += 1;
        if step == 0 {
            for n in (min_note..=max_note).rev() {
                let any = (0..DATA_W as usize).any(|b| note_ink[n as usize][b] != 0);
                if !any {
                    continue;
                }
                let lab = note_label(n as u8);
                text_str(&mut screen, y, 0, &lab, GRAY, BLACK);
                for b in 0..DATA_W {
                    let vel = note_ink[n as usize][b as usize];
                    if vel != 0 {
                        put(&mut screen, y, LABEL_W + b, shade(vel), note_col[n as usize][b as usize], BLACK);
                    } else {
                        put(&mut screen, y, LABEL_W + b, '.', GRAY, BLACK);
                    }
                }
                y += 1;
            }
        } else {
            for r in 0..piano_rows {
                let note_hi = max_note - r * step;
                let mut note_lo = note_hi - step + 1;
                if note_lo < min_note {
                    note_lo = min_note;
                }
                let lab = note_label(note_hi as u8);
                text_str(&mut screen, y, 0, &lab, GRAY, BLACK);
                for b in 0..DATA_W {
                    let mut vel = 0u8;
                    let mut col = GRAY;
                    for nn in note_lo..=note_hi {
                        if note_ink[nn as usize][b as usize] > vel {
                            vel = note_ink[nn as usize][b as usize];
                            col = note_col[nn as usize][b as usize];
                        }
                    }
                    if vel != 0 {
                        put(&mut screen, y, LABEL_W + b, shade(vel), col, BLACK);
                    } else {
                        put(&mut screen, y, LABEL_W + b, '.', GRAY, BLACK);
                    }
                }
                y += 1;
            }
        }
        draw_ruler(&mut screen, y, collected.dur_ms);
    }
    let _ = y;
    Some(screen)
}

#[cfg(test)]
fn smf(division: u16, tracks: &[&[u8]]) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(b"MThd");
    v.extend_from_slice(&6u32.to_be_bytes());
    let format: u16 = if tracks.len() > 1 { 1 } else { 0 };
    v.extend_from_slice(&format.to_be_bytes());
    v.extend_from_slice(&(tracks.len() as u16).to_be_bytes());
    v.extend_from_slice(&division.to_be_bytes());
    for t in tracks {
        v.extend_from_slice(b"MTrk");
        v.extend_from_slice(&(t.len() as u32).to_be_bytes());
        v.extend_from_slice(t);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_where_data_belongs_starts_the_next_event() {
        // The note-on is missing its velocity. 0x80 is the next status, not a
        // data byte. The note-off still has to parse.
        let bytes = smf(480, &[&[0x00, 0x90, 0x3C, 0x80, 0x3C, 0x00, 0x00, 0xFF, 0x2F, 0x00]]);
        let song = parse_smf(&bytes).unwrap();
        let notes: Vec<_> = song
            .events
            .iter()
            .filter(|e| e.status >= 0x80)
            .map(|e| (e.status, e.data1, e.data2))
            .collect();
        assert_eq!(notes, vec![(0x80, 0x3C, 0x00)]);
    }

    #[test]
    fn vlq_f8_is_a_delta_of_15360() {
        // 0xF8 0x00 is VLQ 15360, then a note-on. Skipping F8 first would desync.
        let bytes = smf(480, &[&[0xF8, 0x00, 0x90, 0x3C, 0x40, 0x00, 0xFF, 0x2F, 0x00]]);
        let song = parse_smf(&bytes).unwrap();
        let note = song.events.iter().find(|e| e.status == 0x90).unwrap();
        assert_eq!(note.abs_tick, 15360);
        assert_eq!(note.play_us, 16_000_000);
    }

    #[test]
    fn realtime_does_not_clear_running_status() {
        let bytes = smf(
            480,
            &[&[0x00, 0x90, 0x3C, 0xF8, 0x40, 0x00, 0xF8, 0x00, 0x3C, 0x00, 0x00, 0xFF, 0x2F, 0x00]],
        );
        let song = parse_smf(&bytes).unwrap();
        let notes: Vec<_> = song.events.iter().filter(|e| e.status == 0x90).collect();
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0].data1, 0x3C);
        assert_eq!(notes[0].data2, 0x40);
        assert_eq!(notes[1].data2, 0);
        assert_eq!(notes[1].abs_tick, 0);
    }

    #[test]
    fn note_air_leaves_a_held_note_alone() {
        let bytes = smf(
            480,
            &[&[0x00, 0x90, 0x3C, 0x40, 0x83, 0x60, 0x80, 0x3C, 0x00, 0x00, 0xFF, 0x2F, 0x00]],
        );
        let song = parse_smf(&bytes).unwrap();
        let off = song.events.iter().find(|e| e.status == 0x80).unwrap();
        assert_eq!(off.abs_us, 500_000);
        assert_eq!(off.play_us, 500_000);
    }

    #[test]
    fn note_air_stops_before_the_next_same_note() {
        let same = smf(480, &[&[0x00, 0x90, 0x3C, 0x7F, 0x00, 0x80, 0x3C, 0x00, 0x00, 0xFF, 0x2F, 0x00]]);
        let song = parse_smf(&same).unwrap();
        let off = song.events.iter().find(|e| e.status == 0x80).unwrap();
        assert_eq!(off.play_us, 2000);
        // Tick 1 is 500000/480 us, which is inside the 2 ms air.
        let early = smf(
            480,
            &[&[
                0x00, 0x90, 0x3C, 0x7F, 0x00, 0x80, 0x3C, 0x00, 0x01, 0x90, 0x3C, 0x7F, 0x00, 0xFF, 0x2F, 0x00,
            ]],
        );
        let song = parse_smf(&early).unwrap();
        let off = song.events.iter().find(|e| e.status == 0x80).unwrap();
        let next = song
            .events
            .iter()
            .filter(|e| e.status == 0x90 && e.abs_tick == 1)
            .next()
            .unwrap();
        assert_eq!(off.play_us, next.play_us - 1);
    }

    #[test]
    fn release_moves_ahead_of_another_tracks_note_on() {
        let track0 = [0x64u8, 0x90, 0x3E, 0x40, 0x00, 0xFF, 0x2F, 0x00];
        let track1 = [0x00u8, 0x90, 0x3C, 0x40, 0x64, 0x80, 0x3C, 0x00, 0x00, 0xFF, 0x2F, 0x00];
        let song = parse_smf(&smf(480, &[&track0, &track1])).unwrap();
        let at: Vec<_> = song.events.iter().filter(|e| e.abs_tick == 100 && e.status != 0).collect();
        assert_eq!(at[0].status, 0x80);
        assert_eq!(at[0].data1, 0x3C);
        assert_eq!(at[1].status, 0x90);
        assert_eq!(at[1].data1, 0x3E);
        let play: Vec<_> = song
            .order
            .iter()
            .map(|&i| &song.events[i as usize])
            .filter(|e| e.abs_tick == 100 && e.status != 0)
            .collect();
        assert_eq!(play[0].status, 0x80);
        assert_eq!(play[0].data1, 0x3C);
        assert_eq!(play[1].status, 0x90);
        assert_eq!(play[1].data1, 0x3E);
    }

    #[test]
    fn zero_length_hit_stays_on_then_off() {
        let bytes = smf(480, &[&[0x00, 0x90, 0x3C, 0x40, 0x00, 0x80, 0x3C, 0x00, 0x00, 0xFF, 0x2F, 0x00]]);
        let song = parse_smf(&bytes).unwrap();
        assert_eq!(song.events[0].status, 0x90);
        assert_eq!(song.events[1].status, 0x80);
    }

    #[test]
    fn format_2_is_rejected() {
        let mut bytes = smf(480, &[&[0x00, 0xFF, 0x2F, 0x00]]);
        bytes[9] = 2;
        assert_eq!(parse_smf(&bytes).unwrap_err(), "MIDI format 2 is not supported.");
    }

    #[test]
    fn smpte_save_becomes_ppq_480() {
        // 0xE250 is 30 fps, 80 ticks/frame. 2400 ticks is one second.
        let bytes = smf(0xE250, &[&[0x00, 0xFF, 0x51, 0x03, 0x0F, 0x42, 0x40, 0x92, 0x60, 0x90, 0x3C, 0x40, 0x00, 0xFF, 0x2F, 0x00]]);
        let song = parse_smf(&bytes).unwrap();
        let note = song.events.iter().find(|e| e.status == 0x90).unwrap();
        assert_eq!(note.abs_tick, 2400);
        assert_eq!(note.abs_us, 1_000_000);
        assert_eq!(song.division, 0xE250);
        let saved = save_bytes(&song, song.division, 100);
        let again = parse_smf(&saved).unwrap();
        assert_eq!(again.division, 480);
        let note = again.events.iter().find(|e| e.status == 0x90).unwrap();
        assert_eq!(note.abs_tick, 960);
        assert!(saved.windows(6).any(|w| w == [0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20]));
    }

    #[test]
    fn speed_scales_saved_tempo() {
        let bytes = smf(480, &[&[0x00, 0x90, 0x3C, 0x40, 0x00, 0xFF, 0x2F, 0x00]]);
        let song = parse_smf(&bytes).unwrap();
        let saved = save_bytes(&song, 480, 200);
        assert!(saved.windows(6).any(|w| w == [0xFF, 0x51, 0x03, 0x03, 0xD0, 0x90]));
    }

    #[test]
    fn smpte_drop_frame_is_2997() {
        // 0xE364 is 29.97 fps and 100 ticks per frame. 30000 ticks is 300 frames.
        let bytes = smf(0xE364, &[&[0x81, 0xEA, 0x30, 0x90, 0x3C, 0x40, 0x00, 0xFF, 0x2F, 0x00]]);
        let song = parse_smf(&bytes).unwrap();
        let note = song.events.iter().find(|e| e.status == 0x90).unwrap();
        assert_eq!(note.abs_tick, 30000);
        assert_eq!(note.abs_us, 10_010_000);
        let screen = build_score(&song).unwrap();
        let text: String = screen.cells.iter().map(|cell| cell.ch).collect();
        assert!(text.contains("29.97"));
    }

    #[test]
    fn save_keeps_the_time_signature() {
        let bytes = smf(
            480,
            &[&[
                0x00, 0xFF, 0x58, 0x04, 0x03, 0x02, 0x18, 0x08, 0x00, 0x90, 0x3C, 0x40, 0x00, 0xFF, 0x2F, 0x00,
            ]],
        );
        let song = parse_smf(&bytes).unwrap();
        assert_eq!(song.time_num, 3);
        assert_eq!(song.time_den_pow, 2);
        let again = parse_smf(&save_bytes(&song, 480, 100)).unwrap();
        assert_eq!(again.time_num, 3);
        assert_eq!(again.time_den_pow, 2);
    }

    #[test]
    fn score_title_decodes_a_surrogate_pair() {
        let bytes = smf(480, &[&[0x00, 0x90, 0x3C, 0x40, 0x00, 0xFF, 0x2F, 0x00]]);
        let mut song = parse_smf(&bytes).unwrap();
        song.name = vec![0xD83C, 0xDFB5];
        let screen = build_score(&song).unwrap();
        let title: String = screen.cells.iter().map(|cell| cell.ch).collect();
        assert!(title.contains('\u{1F3B5}'));
    }

    #[test]
    fn score_draws_the_header_and_a_piano_row() {
        let bytes = smf(480, &[&[0x00, 0x90, 0x3C, 0x64, 0x83, 0x60, 0x80, 0x3C, 0x00, 0x00, 0xFF, 0x2F, 0x00]]);
        let song = parse_smf(&bytes).unwrap();
        let screen = build_score(&song).unwrap();
        assert!(screen.height >= 10);
        let title: String = screen.cells.iter().map(|cell| cell.ch).collect();
        assert!(title.contains("STENCIL"));
        let note = screen.cells.iter().find(|cell| cell.ch == '\u{2588}').unwrap();
        assert_eq!(note.fg, CH_COLOR[0]);
        assert_eq!(note.bg, BLACK);
        let ansi = String::from_utf8(screen.to_ansi()).unwrap();
        assert!(ansi.contains("\u{1b}[38;2;255;72;72m"));
        assert!(ansi.contains("\u{1b}[48;2;0;0;0m"));
    }

    #[test]
    fn first_note_after_one_beat_is_half_a_second() {
        // VLQ 480 (0x83 0x60) at 480 PPQ and the default 120 bpm is 500_000 µs.
        let bytes = smf(480, &[&[0x83, 0x60, 0x90, 0x3C, 0x40, 0x00, 0xFF, 0x2F, 0x00]]);
        let song = parse_smf(&bytes).unwrap();
        let note = song.events.iter().find(|e| e.status == 0x90).unwrap();
        assert_eq!(note.abs_tick, 480);
        assert_eq!(note.play_us, 500_000);
        assert_eq!(first_note_us(&song), 500_000);

        let immediate = parse_smf(&smf(480, &[&[0x00, 0x90, 0x3C, 0x40, 0x00, 0xFF, 0x2F, 0x00]])).unwrap();
        assert_eq!(first_note_us(&immediate), 0);

        // A zero-velocity note-on is a note-off, so it does not count as the start.
        let silent = parse_smf(&smf(
            480,
            &[&[0x00, 0x90, 0x3C, 0x00, 0x83, 0x60, 0x90, 0x3C, 0x40, 0x00, 0xFF, 0x2F, 0x00]],
        ))
        .unwrap();
        assert_eq!(first_note_us(&silent), 500_000);
    }

    #[test]
    fn gold_saucer_if_present() {
        let path = r"D:\MID\final fantasy\ff7\ff7-d2\ff7-2-19-gold_saucer.mid";
        let Ok(data) = std::fs::read(path) else {
            return;
        };
        let song = parse_smf(&data).expect("gold saucer");
        let ons = song.events.iter().filter(|e| e.status & 0xF0 == 0x90 && e.data2 > 0).count();
        assert_eq!(ons, 3010);
        assert!(song.events.iter().any(|e| e.status & 0xF0 == 0xC0 && e.data1 == 97));
        assert_eq!(song.division, 480);
    }

    #[test]
    fn event_cap_reaches_two_million() {
        let mut cap = 0usize;
        while cap < MAX_EVENTS {
            cap = next_event_cap(cap).unwrap();
        }
        assert_eq!(cap, MAX_EVENTS);
        assert!(next_event_cap(cap).is_err());
    }

    #[test]
    fn split_sysex_is_scheduled_when_it_finishes() {
        let bytes = smf(
            480,
            &[&[
                0x00, 0xF0, 0x04, 0x7E, 0x7F, 0x09, 0x01, 0x00, 0x90, 0x3C, 0x40, 0x64, 0xF7, 0x02, 0x00, 0xF7, 0x00,
                0xFF, 0x2F, 0x00,
            ]],
        );
        let song = parse_smf(&bytes).unwrap();
        let note = song.events.iter().find(|e| e.status == 0x90).unwrap();
        let sx = song.events.iter().find(|e| e.status == 0xF0).unwrap();
        assert_eq!(note.abs_tick, 0);
        assert_eq!(sx.abs_tick, 100);
        assert!(sx.play_us > note.play_us);
        let buf = sx.sysex.as_ref().unwrap();
        assert!(buf.contains(&0xF7));
        let order: Vec<u8> = song
            .order
            .iter()
            .map(|&i| song.events[i as usize].status)
            .filter(|&status| status == 0x90 || status == 0xF0)
            .collect();
        assert_eq!(order, vec![0x90, 0xF0]);
    }

    #[test]
    fn speed_scales_the_tempo_before_the_first_meta() {
        let bytes = smf(
            480,
            &[&[
                0x00, 0x90, 0x3C, 0x40, 0x83, 0x60, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20, 0x00, 0xFF, 0x2F, 0x00,
            ]],
        );
        let song = parse_smf(&bytes).unwrap();
        let saved = save_bytes(&song, 480, 200);
        let scaled = [0xFFu8, 0x51, 0x03, 0x03, 0xD0, 0x90];
        assert_eq!(saved.windows(6).filter(|w| *w == scaled).count(), 2);
    }

    #[test]
    fn tempo_at_tick_zero_is_not_duplicated() {
        let bytes = smf(
            480,
            &[&[0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20, 0x00, 0x90, 0x3C, 0x40, 0x00, 0xFF, 0x2F, 0x00]],
        );
        let mut song = parse_smf(&bytes).unwrap();
        let scaled = [0xFFu8, 0x51, 0x03, 0x03, 0xD0, 0x90];
        assert_eq!(save_bytes(&song, 480, 200).windows(6).filter(|w| *w == scaled).count(), 1);
        for ev in &mut song.events {
            if ev.status == 0xFF && ev.data1 == 0x51 {
                ev.tempo_us = 0;
            }
        }
        assert_eq!(save_bytes(&song, 480, 200).windows(6).filter(|w| *w == scaled).count(), 1);
    }

    #[test]
    fn vlq_round_trip_past_28_bits() {
        for v in [0u32, 127, 128, 0x0FFF_FFFF, 0x1000_0000, 0x107F_FFFF, 0x1FFF_FFFF, u32::MAX] {
            let mut out = Vec::new();
            push_vlq(&mut out, v);
            let mut i = 0usize;
            assert_eq!(read_vlq(&out, &mut i), Some(v), "{v:#x}");
            assert_eq!(i, out.len());
        }
        let mut i = 0usize;
        assert_eq!(read_vlq(&[0x80, 0x80, 0x80, 0x80, 0x80], &mut i), None);
    }
}
