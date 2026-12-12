# stencil-music

Windows MIDI player. It opens a Standard MIDI File, plays it, and draws an 80-column score.

Format 0 and 1 play. Format 2 is rejected. Opening a file starts playback. A second launch with a `.mid` or `.midi` path opens that file in the window that is already running.

## Build

Windows, a Rust toolchain, and the Windows SDK. The build uses `rc.exe` to embed the icon.

From this directory:

```bat
cargo build
target\debug\stencil-music.exe [file.mid]
```

## Sound

The default output is FluidSynth with GeneralUser GS. MIDI Mapper and the Windows MIDI ports are the other outputs.

The program looks for `synth\` next to the executable and in parent directories. That folder holds:

- `libfluidsynth-3.dll` and `sndfile.dll`
- `GeneralUser-GS.sf2`, the default bank
- `FluidR3_GM.sf2`, optional

`synth\FluidR3_GM.sf2` is not in this repository. GitHub rejects files over 100 MB. Copy that bank into `synth\` to use it. Its license is `synth\LICENSE-fluidr3.txt`.

## Score and save

Each MIDI channel has its own 32-bit color. Save score writes UTF-8 ANSI with 24-bit color and CRLF line endings.

Save MIDI writes one format 0 track. The notes and the first time signature stay. Tempo follows the current speed. System exclusive messages are left out.

## License

BSD 3-Clause. Copyright (c) 2026 stencil. See [LICENSE](LICENSE).

FluidSynth, GeneralUser GS, and FluidR3 GM keep their own licenses in `synth\`.
