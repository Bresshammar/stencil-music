//! Windows MIDI player. The MIDI worker times events with a waitable timer
//! and QueryPerformanceCounter. FluidSynth plays the default SoundFont, and
//! the score is an 80-column picture in 32-bit color.

pub mod player;
pub mod screen;
pub mod smf;
pub mod synth;
pub mod wide;

pub use player::Player;
pub use screen::Screen;
