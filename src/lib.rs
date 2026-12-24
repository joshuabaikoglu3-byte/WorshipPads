//! Worship Pads: ambient pads in every key, played from the window or over MIDI.
//!
//! Three threads work together and never wait on each other for long:
//! the window (`ui`), the MIDI callbacks (`midi_input`) and the audio supervisor
//! (`audio_output`). They share one `PadController`; the audio callback itself only
//! reads the controller's `SynthTarget` with a non-blocking `try_lock`.

pub mod audio_output;
pub mod controller;
pub mod i18n;
pub mod led_feedback;
pub mod midi_input;
pub mod midi_message;
pub mod settings;
pub mod synth;
pub mod ui;

use std::sync::Arc;

/// Asks the window to redraw, e.g. after a MIDI message changed what is playing.
pub type RepaintRequest = Arc<dyn Fn() + Send + Sync>;
