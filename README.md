# stencil-music

MIDI player broken out of the stencil editor. The Rust program opens a Standard MIDI File, plays it, and draws an ANSI score.

## Build

From this directory:

```bat
cargo build
target\debug\stencil-music.exe [file.mid]
```

`synth\` holds FluidSynth, `sndfile.dll`, and GeneralUser GS. The player looks for that folder next to the executable and in parent directories, so the debug build finds the copy in this tree. Format 0 and 1 play. Format 2 is rejected. GeneralUser GS is the default bank.

FluidR3 GM is optional. `synth\FluidR3_GM.sf2` is not in this repository because it is larger than GitHub's 100 MB file limit. Copy that bank into `synth\` to use it. Its license is `synth\LICENSE-fluidr3.txt`.

The C player is archived at `E:\ARKIV\REPOS\stencil-music-c`.

## License

BSD 3-Clause. Copyright (c) 2026 stencil. See [LICENSE](LICENSE).
