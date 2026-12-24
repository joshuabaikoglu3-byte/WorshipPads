//! The app's brain: holds the settings and what is playing, and turns key presses,
//! MIDI messages and slider moves into a `SynthTarget` for the audio thread.
//! Shared by the window, the MIDI callbacks and the audio supervisor.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use crate::i18n::Language;
use crate::midi_message::{MidiMessage, MidiMessageKind};
use crate::settings::{
    ChordVoicing, KEY_COUNT, MidiMappableControl, NoteMode, SONG_SOUND_SLIDERS, Setlist, SetlistSong, Settings,
    SliderControl, SoundPreset,
};
use crate::synth::{QUICK_CONTROL_GLIDE_SECONDS, SynthTarget};

pub type SharedController = Arc<Mutex<PadController>>;
pub type SharedSynthTarget = Arc<Mutex<SynthTarget>>;

const PROGRAM_CHANGE_FOR_STOP: u8 = 12;
const CONTROLLER_BUTTON_PRESSED_THRESHOLD: u8 = 64;
const HIGHEST_CONTROLLER_VALUE: f32 = 127.0;
/// How close (as a share of the slider range) a knob must come to take over again.
const PICKUP_TOLERANCE_SHARE: f32 = 0.03;

/// While learning key buttons, each learned key moves on to the next one until B.
fn next_key_to_learn(learned_control: MidiMappableControl) -> Option<MidiMappableControl> {
    match learned_control {
        MidiMappableControl::Key(pitch_class) if pitch_class + 1 < KEY_COUNT => {
            Some(MidiMappableControl::Key(pitch_class + 1))
        }
        _ => None,
    }
}

/// A panic elsewhere must not take MIDI or the window down with it, so a poisoned lock is still used.
pub fn lock_controller(shared_controller: &SharedController) -> MutexGuard<'_, PadController> {
    shared_controller.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Debug, PartialEq)]
pub struct MidiActivity {
    pub description: String,
    pub is_on_listened_channel: bool,
    pub received_at: Instant,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidiInputState {
    pub name: String,
    /// False while another program holds the device.
    pub is_connected: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioStatus {
    pub device_name: Option<String>,
    pub sample_rate: u32,
    pub problem: Option<AudioProblem>,
}

/// Kept as data, so the window can show it in the language chosen at that moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioProblem {
    NoOutputDevice,
    DeviceNotFound {
        device_name: String,
    },
    UnsupportedSampleFormat {
        device_name: String,
        sample_format: String,
    },
    /// Reported by the operating system's audio layer, which only speaks English.
    DeviceError {
        device_name: String,
        details: String,
    },
}

impl AudioProblem {
    pub fn describe(&self, language: Language) -> String {
        match self {
            Self::NoOutputDevice => language.texts().no_audio_output.to_string(),
            Self::DeviceNotFound { device_name } => language.device_not_found(device_name),
            Self::UnsupportedSampleFormat { device_name, sample_format } => {
                language.unsupported_sample_format(device_name, sample_format)
            }
            Self::DeviceError { device_name, details } => format!("{device_name}: {details}"),
        }
    }
}

pub struct PadController {
    settings: Settings,
    playing_pitch_class: Option<u8>,
    /// The song in the active setlist that was started last; "next" continues from here.
    current_song_index: Option<usize>,
    /// The key that sounded last, so Play can bring the pad back after Stop.
    last_pitch_class: Option<u8>,
    /// Short for knobs and sliders, the fade time while a song's own sound glides in.
    control_glide_seconds: f32,
    /// Where each mapped knob was last seen, in slider units.
    knob_positions: BTreeMap<SliderControl, f32>,
    /// Sliders that changed without their knob; the knob takes over again once it reaches the slider.
    sliders_awaiting_pickup: BTreeSet<SliderControl>,
    voice_generation: u64,
    learning_control: Option<MidiMappableControl>,
    last_midi_activity: Option<MidiActivity>,
    midi_inputs: Vec<MidiInputState>,
    audio_status: AudioStatus,
    audio_output_names: Vec<String>,
    /// Looked up once; used whenever the user has not picked a language.
    system_language: Language,
    synth_target: SharedSynthTarget,
}

impl PadController {
    pub fn new(settings: Settings, synth_target: SharedSynthTarget) -> Self {
        let pad_controller = Self {
            settings,
            playing_pitch_class: None,
            current_song_index: None,
            last_pitch_class: None,
            control_glide_seconds: QUICK_CONTROL_GLIDE_SECONDS,
            knob_positions: BTreeMap::new(),
            // Where the knobs are is unknown at start-up, so none may jump the sound on its first move.
            sliders_awaiting_pickup: SliderControl::ALL.into_iter().collect(),
            voice_generation: 0,
            learning_control: None,
            last_midi_activity: None,
            midi_inputs: Vec::new(),
            audio_status: AudioStatus::default(),
            audio_output_names: Vec::new(),
            system_language: Language::of_system(),
            synth_target,
        };
        pad_controller.publish_synth_target();
        pad_controller
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn language(&self) -> Language {
        self.settings.language.unwrap_or(self.system_language)
    }

    pub fn system_language(&self) -> Language {
        self.system_language
    }

    /// `None` follows the system language again.
    pub fn select_language(&mut self, language: Option<Language>) {
        self.settings.language = language;
    }

    pub fn playing_pitch_class(&self) -> Option<u8> {
        self.playing_pitch_class
    }

    /// Which mapped buttons should be lit: the sounding key, the current sound and Play while a pad sounds.
    pub fn button_lights(&self) -> BTreeMap<u8, bool> {
        let mut button_lights: BTreeMap<u8, bool> = BTreeMap::new();
        for (mappable_control, controller_number) in &self.settings.controller_numbers {
            let is_lit = match mappable_control {
                MidiMappableControl::Key(pitch_class) => self.playing_pitch_class == Some(*pitch_class),
                MidiMappableControl::Sound(sound_preset) => self.settings.sound_preset == *sound_preset,
                MidiMappableControl::Play => self.playing_pitch_class.is_some(),
                MidiMappableControl::Stop
                | MidiMappableControl::PreviousSong
                | MidiMappableControl::NextSong
                | MidiMappableControl::Slider(_) => continue,
            };
            *button_lights.entry(*controller_number).or_insert(false) |= is_lit;
        }
        button_lights
    }

    pub fn learning_control(&self) -> Option<MidiMappableControl> {
        self.learning_control
    }

    pub fn last_midi_activity(&self) -> Option<&MidiActivity> {
        self.last_midi_activity.as_ref()
    }

    pub fn midi_inputs(&self) -> &[MidiInputState] {
        &self.midi_inputs
    }

    pub fn audio_status(&self) -> &AudioStatus {
        &self.audio_status
    }

    pub fn audio_output_names(&self) -> &[String] {
        &self.audio_output_names
    }

    // Playing

    pub fn play_key(&mut self, pitch_class: u8) {
        let pitch_class = pitch_class % KEY_COUNT;
        if self.playing_pitch_class == Some(pitch_class) {
            return;
        }
        self.playing_pitch_class = Some(pitch_class);
        self.last_pitch_class = Some(pitch_class);
        self.replace_sounding_voice();
    }

    pub fn stop(&mut self) {
        if self.playing_pitch_class.take().is_some() {
            self.replace_sounding_voice();
        }
    }

    /// What Play would start: the key that sounded last, otherwise the next song in the setlist.
    pub fn resume_pitch_class(&self) -> Option<u8> {
        self.last_pitch_class.or_else(|| self.next_song().map(|next_song| next_song.pitch_class))
    }

    pub fn resume(&mut self) {
        if self.playing_pitch_class.is_some() {
            return;
        }
        match self.last_pitch_class {
            Some(last_pitch_class) => self.play_key(last_pitch_class),
            None => self.play_next_song(),
        }
    }

    pub fn toggle_playing(&mut self) {
        if self.playing_pitch_class.is_some() {
            self.stop();
        } else {
            self.resume();
        }
    }

    pub fn toggle_key(&mut self, pitch_class: u8) {
        if self.playing_pitch_class == Some(pitch_class % KEY_COUNT) {
            self.stop();
        } else {
            self.play_key(pitch_class);
        }
    }

    // Setlist

    pub fn current_song_index(&self) -> Option<usize> {
        self.current_song_index
    }

    /// The current song, but only while the pad still plays its key and chord.
    pub fn sounding_song(&self) -> Option<&SetlistSong> {
        let current_song = self.settings.active_setlist().songs.get(self.current_song_index?)?;
        let is_sounding = self.playing_pitch_class == Some(current_song.pitch_class)
            && self.settings.chord_voicing == current_song.chord_voicing;
        is_sounding.then_some(current_song)
    }

    /// What "next" would start: the song after the current one, or the first song.
    pub fn next_song(&self) -> Option<&SetlistSong> {
        let next_song_index = self.current_song_index.map_or(0, |current_index| current_index + 1);
        self.settings.active_setlist().songs.get(next_song_index)
    }

    pub fn play_song(&mut self, song_index: usize) {
        let Some(chosen_song) = self.settings.active_setlist().songs.get(song_index).cloned() else {
            return;
        };
        self.current_song_index = Some(song_index);
        let mut needs_new_voice = false;
        if let Some(song_sound) = &chosen_song.sound {
            if self.settings.sound_preset != song_sound.sound_preset {
                self.settings.sound_preset = song_sound.sound_preset;
                needs_new_voice = true;
            }
            for slider_control in SONG_SOUND_SLIDERS {
                self.store_slider_value(slider_control, song_sound.slider_value(slider_control));
            }
            // The song's sound glides in during the same fade as its key.
            self.control_glide_seconds = self.settings.slider_value(SliderControl::FadeTime);
        }
        let pitch_class = chosen_song.pitch_class % KEY_COUNT;
        let is_key_sounding =
            self.playing_pitch_class == Some(pitch_class) && self.settings.chord_voicing == chosen_song.chord_voicing;
        if !is_key_sounding {
            self.settings.chord_voicing = chosen_song.chord_voicing;
            self.playing_pitch_class = Some(pitch_class);
            self.last_pitch_class = Some(pitch_class);
            needs_new_voice = true;
        }
        if needs_new_voice {
            self.replace_sounding_voice();
        } else {
            self.publish_synth_target();
        }
    }

    /// Stores the sound as it is set right now in the song, so it comes back every time the song starts.
    pub fn save_sound_to_song(&mut self, song_index: usize) {
        let current_sound = self.settings.current_song_sound();
        if let Some(chosen_song) = self.settings.active_setlist_mut().songs.get_mut(song_index) {
            chosen_song.sound = Some(current_sound);
        }
    }

    pub fn clear_song_sound(&mut self, song_index: usize) {
        if let Some(chosen_song) = self.settings.active_setlist_mut().songs.get_mut(song_index) {
            chosen_song.sound = None;
        }
    }

    /// The current song has its own sound, but knobs or sliders have moved away from it since.
    pub fn has_unsaved_sound_change(&self) -> bool {
        let current_song_index = self.current_song_index;
        let Some(current_song) =
            current_song_index.and_then(|song_index| self.settings.active_setlist().songs.get(song_index))
        else {
            return false;
        };
        current_song.sound.as_ref().is_some_and(|song_sound| *song_sound != self.settings.current_song_sound())
    }

    pub fn play_next_song(&mut self) {
        let next_song_index = self.current_song_index.map_or(0, |current_index| current_index + 1);
        if next_song_index < self.settings.active_setlist().songs.len() {
            self.play_song(next_song_index);
        }
    }

    pub fn play_previous_song(&mut self) {
        let previous_song_index = self.current_song_index.map_or(0, |current_index| current_index.saturating_sub(1));
        if previous_song_index < self.settings.active_setlist().songs.len() {
            self.play_song(previous_song_index);
        }
    }

    pub fn select_setlist(&mut self, setlist_index: usize) {
        if setlist_index < self.settings.setlists.len() && setlist_index != self.settings.active_setlist_index {
            self.settings.active_setlist_index = setlist_index;
            self.current_song_index = None;
        }
    }

    pub fn add_setlist(&mut self) {
        let setlist_name = format!("Setlist {}", self.settings.setlists.len() + 1);
        self.settings.setlists.push(Setlist { name: setlist_name, songs: Vec::new() });
        self.settings.active_setlist_index = self.settings.setlists.len() - 1;
        self.current_song_index = None;
    }

    /// The last setlist cannot be deleted, so there is always one to show.
    pub fn delete_active_setlist(&mut self) {
        if self.settings.setlists.len() <= 1 {
            return;
        }
        self.settings.setlists.remove(self.settings.active_setlist_index);
        self.settings.active_setlist_index = self.settings.active_setlist_index.min(self.settings.setlists.len() - 1);
        self.current_song_index = None;
    }

    pub fn rename_active_setlist(&mut self, setlist_name: String) {
        self.settings.active_setlist_mut().name = setlist_name;
    }

    /// New songs start in the key and chord that is playing, which is usually what you want to save.
    pub fn add_song(&mut self) {
        let new_song = SetlistSong {
            title: self.language().texts().new_song_title.to_string(),
            pitch_class: self.playing_pitch_class.unwrap_or(0),
            chord_voicing: self.settings.chord_voicing,
            ..SetlistSong::default()
        };
        self.settings.active_setlist_mut().songs.push(new_song);
    }

    pub fn update_song(&mut self, song_index: usize, updated_song: SetlistSong) {
        if let Some(stored_song) = self.settings.active_setlist_mut().songs.get_mut(song_index) {
            *stored_song = SetlistSong { pitch_class: updated_song.pitch_class % KEY_COUNT, ..updated_song };
        }
    }

    pub fn move_song(&mut self, song_index: usize, moves_down: bool) {
        let song_count = self.settings.active_setlist().songs.len();
        let Some(target_index) = (if moves_down { song_index.checked_add(1) } else { song_index.checked_sub(1) })
            .filter(|target_index| *target_index < song_count && song_index < song_count)
        else {
            return;
        };
        self.settings.active_setlist_mut().songs.swap(song_index, target_index);
        self.current_song_index = self.current_song_index.map(|current_index| match current_index {
            moved_index if moved_index == song_index => target_index,
            swapped_index if swapped_index == target_index => song_index,
            unaffected_index => unaffected_index,
        });
    }

    pub fn remove_song(&mut self, song_index: usize) {
        if song_index >= self.settings.active_setlist().songs.len() {
            return;
        }
        self.settings.active_setlist_mut().songs.remove(song_index);
        self.current_song_index = match self.current_song_index {
            Some(current_index) if current_index == song_index => None,
            Some(current_index) if current_index > song_index => Some(current_index - 1),
            unaffected_index => unaffected_index,
        };
    }

    // Sound

    /// A slider moved in the window.
    pub fn set_slider_value(&mut self, slider_control: SliderControl, slider_value: f32) {
        self.store_slider_value(slider_control, slider_value);
        self.control_glide_seconds = QUICK_CONTROL_GLIDE_SECONDS;
        self.publish_synth_target();
    }

    /// Where the knob for this slider is while it waits to take over, if it has been touched.
    pub fn knob_awaiting_pickup(&self, slider_control: SliderControl) -> Option<f32> {
        if self.sliders_awaiting_pickup.contains(&slider_control) {
            self.knob_positions.get(&slider_control).copied()
        } else {
            None
        }
    }

    /// For changes that do not come from the slider's own knob.
    fn store_slider_value(&mut self, slider_control: SliderControl, slider_value: f32) {
        let snapped_value = slider_control.snap(slider_value);
        if self.settings.slider_value(slider_control) != snapped_value {
            self.sliders_awaiting_pickup.insert(slider_control);
        }
        self.settings.slider_values.insert(slider_control, snapped_value);
    }

    /// A knob only takes over once it reaches the slider's value, so the sound never jumps
    /// when a song or the mouse has moved the slider away from where the knob physically is.
    fn apply_knob_position(&mut self, slider_control: SliderControl, knob_value: f32) {
        let knob_value = slider_control.snap(knob_value);
        let current_value = self.settings.slider_value(slider_control);
        let previous_knob_value = self.knob_positions.insert(slider_control, knob_value);
        if self.sliders_awaiting_pickup.contains(&slider_control) {
            let slider_range = slider_control.range();
            let pickup_tolerance = (slider_range.maximum - slider_range.minimum) * PICKUP_TOLERANCE_SHARE;
            let has_reached_value = (knob_value - current_value).abs() <= pickup_tolerance;
            let has_passed_value = previous_knob_value.is_some_and(|previous_knob_value| {
                (previous_knob_value - current_value).signum() != (knob_value - current_value).signum()
            });
            if !has_reached_value && !has_passed_value {
                return;
            }
            self.sliders_awaiting_pickup.remove(&slider_control);
        }
        self.settings.slider_values.insert(slider_control, knob_value);
        self.control_glide_seconds = QUICK_CONTROL_GLIDE_SECONDS;
        self.publish_synth_target();
    }

    pub fn select_sound_preset(&mut self, sound_preset: SoundPreset) {
        if self.settings.sound_preset != sound_preset {
            self.settings.sound_preset = sound_preset;
            self.rebuild_sounding_voice();
        }
    }

    pub fn select_chord_voicing(&mut self, chord_voicing: ChordVoicing) {
        if self.settings.chord_voicing != chord_voicing {
            self.settings.chord_voicing = chord_voicing;
            self.rebuild_sounding_voice();
        }
    }

    pub fn select_audio_output(&mut self, audio_output_name: Option<String>) {
        self.settings.audio_output_name = audio_output_name;
    }

    // MIDI settings

    pub fn select_midi_input(&mut self, midi_input_name: Option<String>) {
        self.settings.midi_input_name = midi_input_name;
    }

    pub fn select_midi_channel(&mut self, midi_channel: Option<u8>) {
        self.settings.midi_channel = midi_channel.filter(|channel_number| (1..=16).contains(channel_number));
    }

    pub fn select_note_mode(&mut self, note_mode: NoteMode) {
        self.settings.note_mode = note_mode;
    }

    pub fn toggle_learning(&mut self, mappable_control: MidiMappableControl) {
        self.learning_control =
            if self.learning_control == Some(mappable_control) { None } else { Some(mappable_control) };
    }

    pub fn cancel_learning(&mut self) {
        self.learning_control = None;
    }

    /// Learns the twelve key buttons one after another, starting at C.
    pub fn start_key_learning(&mut self) {
        self.learning_control = Some(MidiMappableControl::Key(0));
    }

    pub fn skip_learning_key(&mut self) {
        self.learning_control = self.learning_control.and_then(next_key_to_learn);
    }

    pub fn clear_key_controller_numbers(&mut self) {
        self.settings
            .controller_numbers
            .retain(|mappable_control, _| !matches!(mappable_control, MidiMappableControl::Key(_)));
    }

    pub fn key_controller_number(&self, pitch_class: u8) -> Option<u8> {
        self.settings.controller_numbers.get(&MidiMappableControl::Key(pitch_class)).copied()
    }

    /// One knob controls one thing: the number is taken away from any other control first.
    pub fn assign_controller_number(&mut self, mappable_control: MidiMappableControl, controller_number: u8) {
        let controller_number = controller_number.min(127);
        self.settings
            .controller_numbers
            .retain(|_, assigned_controller_number| *assigned_controller_number != controller_number);
        self.settings.controller_numbers.insert(mappable_control, controller_number);
        self.learning_control = None;
    }

    pub fn clear_controller_number(&mut self, mappable_control: MidiMappableControl) {
        self.settings.controller_numbers.remove(&mappable_control);
    }

    // Incoming MIDI

    pub fn handle_midi_message(&mut self, input_name: &str, message_bytes: &[u8]) {
        let Some(midi_message) = MidiMessage::parse(message_bytes) else {
            return;
        };
        if self.settings.midi_input_name.as_deref().is_some_and(|selected_input_name| selected_input_name != input_name)
        {
            return;
        }
        let is_on_listened_channel =
            self.settings.midi_channel.is_none_or(|listened_channel| listened_channel == midi_message.channel);
        self.last_midi_activity = Some(MidiActivity {
            description: midi_message.describe(self.language()),
            is_on_listened_channel,
            received_at: Instant::now(),
        });
        if !is_on_listened_channel {
            return;
        }

        match midi_message.kind {
            MidiMessageKind::NoteOn { note, .. } => self.handle_note_on(note),
            MidiMessageKind::ControlChange { controller_number, value } => {
                self.handle_control_change(controller_number, value);
            }
            MidiMessageKind::ProgramChange { program } => self.handle_program_change(program),
            _ => {}
        }
    }

    fn handle_note_on(&mut self, note: u8) {
        let pitch_class = note % KEY_COUNT;
        match self.settings.note_mode {
            NoteMode::Toggle => self.toggle_key(pitch_class),
            NoteMode::Latch => self.play_key(pitch_class),
        }
    }

    fn handle_program_change(&mut self, program: u8) {
        if program < KEY_COUNT {
            self.play_key(program);
        } else if program == PROGRAM_CHANGE_FOR_STOP {
            self.stop();
        }
    }

    fn handle_control_change(&mut self, controller_number: u8, controller_value: u8) {
        let is_button_press = controller_value >= CONTROLLER_BUTTON_PRESSED_THRESHOLD;
        if let Some(learning_control) = self.learning_control {
            // The release of the button just learned must not be taken as the next key's button.
            if matches!(learning_control, MidiMappableControl::Key(_)) && !is_button_press {
                return;
            }
            self.assign_controller_number(learning_control, controller_number);
            self.learning_control = next_key_to_learn(learning_control);
            return;
        }
        let mapped_controls: Vec<MidiMappableControl> = self
            .settings
            .controller_numbers
            .iter()
            .filter(|(_, assigned_controller_number)| **assigned_controller_number == controller_number)
            .map(|(mappable_control, _)| *mappable_control)
            .collect();
        for mappable_control in mapped_controls {
            match mappable_control {
                MidiMappableControl::Slider(slider_control) => {
                    let slider_range = slider_control.range();
                    let knob_value = slider_range.minimum
                        + f32::from(controller_value) / HIGHEST_CONTROLLER_VALUE
                            * (slider_range.maximum - slider_range.minimum);
                    self.apply_knob_position(slider_control, knob_value);
                }
                // Buttons and pedals send 127 when pressed and 0 when released; only the press counts.
                MidiMappableControl::Stop => {
                    if is_button_press {
                        self.stop();
                    }
                }
                MidiMappableControl::Play => {
                    if is_button_press {
                        self.resume();
                    }
                }
                MidiMappableControl::Key(pitch_class) => {
                    if is_button_press {
                        self.handle_note_on(pitch_class);
                    }
                }
                MidiMappableControl::PreviousSong => {
                    if is_button_press {
                        self.play_previous_song();
                    }
                }
                MidiMappableControl::NextSong => {
                    if is_button_press {
                        self.play_next_song();
                    }
                }
                MidiMappableControl::Sound(sound_preset) => {
                    if is_button_press {
                        self.select_sound_preset(sound_preset);
                    }
                }
            }
        }
    }

    // Reports from the MIDI and audio threads. They return whether anything changed, so the window only redraws then.

    pub fn update_midi_inputs(&mut self, midi_inputs: Vec<MidiInputState>) -> bool {
        let has_changed = self.midi_inputs != midi_inputs;
        self.midi_inputs = midi_inputs;
        has_changed
    }

    pub fn update_audio_state(&mut self, audio_status: AudioStatus, audio_output_names: Vec<String>) -> bool {
        let has_changed = self.audio_status != audio_status || self.audio_output_names != audio_output_names;
        self.audio_status = audio_status;
        self.audio_output_names = audio_output_names;
        has_changed
    }

    // Synth target

    /// A new key, or stop: the audio thread fades the current chord out and the new one in.
    fn replace_sounding_voice(&mut self) {
        self.voice_generation += 1;
        self.publish_synth_target();
    }

    /// Another preset or voicing: cross-fade into the same key with the new sound.
    fn rebuild_sounding_voice(&mut self) {
        if self.playing_pitch_class.is_some() {
            self.voice_generation += 1;
        }
        self.publish_synth_target();
    }

    fn publish_synth_target(&self) {
        let synth_target = SynthTarget {
            playing_pitch_class: self.playing_pitch_class,
            voice_generation: self.voice_generation,
            sound_preset: self.settings.sound_preset,
            chord_voicing: self.settings.chord_voicing,
            volume: self.settings.slider_value(SliderControl::Volume) / 100.0,
            brightness: self.settings.slider_value(SliderControl::Brightness) / 100.0,
            shimmer: self.settings.slider_value(SliderControl::Shimmer) / 100.0,
            reverb: self.settings.slider_value(SliderControl::Reverb) / 100.0,
            movement: self.settings.slider_value(SliderControl::Movement) / 100.0,
            fade_seconds: self.settings.slider_value(SliderControl::FadeTime),
            control_glide_seconds: self.control_glide_seconds,
        };
        *self.synth_target.lock().unwrap_or_else(PoisonError::into_inner) = synth_target;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_controller() -> (PadController, SharedSynthTarget) {
        let synth_target = Arc::new(Mutex::new(SynthTarget::default()));
        (PadController::new(Settings::default(), synth_target.clone()), synth_target)
    }

    fn published_target(synth_target: &SharedSynthTarget) -> SynthTarget {
        *synth_target.lock().expect("synth target lock")
    }

    #[test]
    fn notes_select_the_key_in_any_octave_and_the_same_key_stops_it() {
        let (mut pad_controller, synth_target) = new_controller();

        pad_controller.handle_midi_message("Keyboard", &[0x90, 67, 100]);
        assert_eq!(pad_controller.playing_pitch_class(), Some(7));
        assert_eq!(published_target(&synth_target).playing_pitch_class, Some(7));

        pad_controller.handle_midi_message("Keyboard", &[0x90, 43, 90]);
        assert_eq!(pad_controller.playing_pitch_class(), None);
    }

    #[test]
    fn latch_mode_keeps_playing_when_the_same_key_is_pressed_again() {
        let (mut pad_controller, _) = new_controller();
        pad_controller.select_note_mode(NoteMode::Latch);

        pad_controller.handle_midi_message("Keyboard", &[0x90, 62, 100]);
        pad_controller.handle_midi_message("Keyboard", &[0x90, 74, 100]);

        assert_eq!(pad_controller.playing_pitch_class(), Some(2));
    }

    #[test]
    fn note_off_and_velocity_zero_do_nothing() {
        let (mut pad_controller, _) = new_controller();
        pad_controller.play_key(4);

        pad_controller.handle_midi_message("Keyboard", &[0x80, 64, 0]);
        pad_controller.handle_midi_message("Keyboard", &[0x90, 64, 0]);

        assert_eq!(pad_controller.playing_pitch_class(), Some(4));
    }

    #[test]
    fn program_changes_select_keys_and_twelve_stops() {
        let (mut pad_controller, _) = new_controller();

        pad_controller.handle_midi_message("Playback", &[0xC0, 2]);
        assert_eq!(pad_controller.playing_pitch_class(), Some(2));
        pad_controller.handle_midi_message("Playback", &[0xC0, 2]);
        assert_eq!(pad_controller.playing_pitch_class(), Some(2));
        pad_controller.handle_midi_message("Playback", &[0xC0, 12]);
        assert_eq!(pad_controller.playing_pitch_class(), None);
        pad_controller.handle_midi_message("Playback", &[0xC0, 40]);
        assert_eq!(pad_controller.playing_pitch_class(), None);
    }

    #[test]
    fn mapped_controllers_move_sliders_onto_their_steps() {
        let (mut pad_controller, synth_target) = new_controller();

        // At start-up the knobs first have to pass the current values (45% and 3 s) before they take over.
        pad_controller.handle_midi_message("Keyboard", &[0xB0, 74, 127]);
        assert_eq!(pad_controller.settings().slider_value(SliderControl::Brightness), 45.0);
        pad_controller.handle_midi_message("Keyboard", &[0xB0, 74, 0]);
        pad_controller.handle_midi_message("Keyboard", &[0xB0, 74, 127]);
        pad_controller.handle_midi_message("Keyboard", &[0xB0, 73, 0]);
        pad_controller.handle_midi_message("Keyboard", &[0xB0, 73, 64]);

        assert_eq!(pad_controller.settings().slider_value(SliderControl::Brightness), 100.0);
        assert_eq!(pad_controller.settings().slider_value(SliderControl::FadeTime), 5.5);
        assert_eq!(published_target(&synth_target).brightness, 1.0);
    }

    #[test]
    fn learning_assigns_the_next_controller_and_takes_it_from_other_controls() {
        let (mut pad_controller, _) = new_controller();
        pad_controller.play_key(9);

        pad_controller.toggle_learning(MidiMappableControl::Stop);
        pad_controller.handle_midi_message("Pedal", &[0xB0, 7, 127]);

        assert_eq!(pad_controller.learning_control(), None);
        assert_eq!(pad_controller.settings().controller_numbers.get(&MidiMappableControl::Stop), Some(&7));
        assert_eq!(
            pad_controller.settings().controller_numbers.get(&MidiMappableControl::Slider(SliderControl::Volume)),
            None
        );

        pad_controller.handle_midi_message("Pedal", &[0xB0, 7, 0]);
        assert_eq!(pad_controller.playing_pitch_class(), Some(9));
        pad_controller.handle_midi_message("Pedal", &[0xB0, 7, 127]);
        assert_eq!(pad_controller.playing_pitch_class(), None);
    }

    #[test]
    fn key_buttons_are_learned_in_order_and_releases_are_ignored() {
        let (mut pad_controller, _) = new_controller();
        pad_controller.start_key_learning();
        for (pitch_class, controller_number) in (0..KEY_COUNT).zip(32u8..) {
            pad_controller.handle_midi_message("nanoKONTROL2", &[0xB0, controller_number, 127]);
            pad_controller.handle_midi_message("nanoKONTROL2", &[0xB0, controller_number, 0]);
            assert_eq!(pad_controller.key_controller_number(pitch_class), Some(controller_number));
        }
        assert_eq!(pad_controller.learning_control(), None);
        assert_eq!(pad_controller.playing_pitch_class(), None);

        pad_controller.handle_midi_message("nanoKONTROL2", &[0xB0, 39, 127]);
        assert_eq!(pad_controller.playing_pitch_class(), Some(7));
        pad_controller.handle_midi_message("nanoKONTROL2", &[0xB0, 39, 0]);
        assert_eq!(pad_controller.playing_pitch_class(), Some(7));
        pad_controller.handle_midi_message("nanoKONTROL2", &[0xB0, 39, 127]);
        assert_eq!(pad_controller.playing_pitch_class(), None);

        pad_controller.clear_key_controller_numbers();
        assert_eq!(pad_controller.key_controller_number(7), None);
        assert_eq!(
            pad_controller.settings().controller_numbers.get(&MidiMappableControl::Slider(SliderControl::Volume)),
            Some(&7)
        );
    }

    #[test]
    fn skipping_moves_on_and_the_last_key_ends_learning() {
        let (mut pad_controller, _) = new_controller();
        pad_controller.start_key_learning();
        pad_controller.skip_learning_key();
        assert_eq!(pad_controller.learning_control(), Some(MidiMappableControl::Key(1)));

        pad_controller.toggle_learning(MidiMappableControl::Key(11));
        pad_controller.handle_midi_message("Pedal", &[0xB0, 64, 127]);
        assert_eq!(pad_controller.key_controller_number(11), Some(64));
        assert_eq!(pad_controller.learning_control(), None);
    }

    fn controller_with_songs() -> (PadController, SharedSynthTarget) {
        let mut settings = Settings::default();
        settings.setlists[0].songs = vec![
            SetlistSong {
                title: "Opening".to_string(),
                pitch_class: 7,
                chord_voicing: ChordVoicing::Open,
                sound: None,
            },
            SetlistSong {
                title: "Worship".to_string(),
                pitch_class: 2,
                chord_voicing: ChordVoicing::Major,
                sound: None,
            },
            SetlistSong {
                title: "Prayer".to_string(),
                pitch_class: 9,
                chord_voicing: ChordVoicing::Minor,
                sound: None,
            },
        ];
        let synth_target = Arc::new(Mutex::new(SynthTarget::default()));
        (PadController::new(settings, synth_target.clone()), synth_target)
    }

    #[test]
    fn next_and_previous_walk_through_the_setlist_and_stop_at_the_ends() {
        let (mut pad_controller, synth_target) = controller_with_songs();

        pad_controller.play_next_song();
        assert_eq!(pad_controller.current_song_index(), Some(0));
        assert_eq!(pad_controller.playing_pitch_class(), Some(7));

        pad_controller.play_next_song();
        pad_controller.play_next_song();
        assert_eq!(pad_controller.current_song_index(), Some(2));
        assert_eq!(pad_controller.playing_pitch_class(), Some(9));
        assert_eq!(published_target(&synth_target).chord_voicing, ChordVoicing::Minor);
        assert_eq!(pad_controller.sounding_song().map(|song| song.title.as_str()), Some("Prayer"));
        assert_eq!(pad_controller.next_song(), None);

        let generation_at_last_song = published_target(&synth_target).voice_generation;
        pad_controller.play_next_song();
        assert_eq!(pad_controller.current_song_index(), Some(2));
        assert_eq!(published_target(&synth_target).voice_generation, generation_at_last_song);

        pad_controller.play_previous_song();
        assert_eq!(pad_controller.current_song_index(), Some(1));
        assert_eq!(pad_controller.settings().chord_voicing, ChordVoicing::Major);
    }

    #[test]
    fn a_manual_key_keeps_the_place_in_the_setlist() {
        let (mut pad_controller, _) = controller_with_songs();
        pad_controller.play_song(0);
        pad_controller.play_key(4);

        assert_eq!(pad_controller.sounding_song(), None);
        assert_eq!(pad_controller.next_song().map(|song| song.title.as_str()), Some("Worship"));
        pad_controller.stop();
        pad_controller.play_next_song();
        assert_eq!(pad_controller.current_song_index(), Some(1));
    }

    #[test]
    fn same_key_with_another_chord_rebuilds_the_voice() {
        let (mut pad_controller, synth_target) = controller_with_songs();
        pad_controller.update_song(
            1,
            SetlistSong { pitch_class: 7, ..pad_controller.settings().active_setlist().songs[1].clone() },
        );
        pad_controller.play_song(0);
        let generation_for_first_song = published_target(&synth_target).voice_generation;

        pad_controller.play_song(1);
        assert_eq!(published_target(&synth_target).voice_generation, generation_for_first_song + 1);
    }

    #[test]
    fn editing_the_setlist_keeps_the_current_song_in_place() {
        let (mut pad_controller, _) = controller_with_songs();
        pad_controller.play_song(1);

        pad_controller.move_song(1, true);
        assert_eq!(pad_controller.current_song_index(), Some(2));
        pad_controller.move_song(0, true);
        assert_eq!(pad_controller.current_song_index(), Some(2));
        pad_controller.remove_song(0);
        assert_eq!(pad_controller.current_song_index(), Some(1));
        pad_controller.remove_song(1);
        assert_eq!(pad_controller.current_song_index(), None);
        pad_controller.move_song(0, false);
        pad_controller.remove_song(99);
        assert_eq!(pad_controller.settings().active_setlist().songs.len(), 1);
    }

    #[test]
    fn setlists_can_be_added_switched_and_deleted_but_never_all() {
        let (mut pad_controller, _) = controller_with_songs();
        pad_controller.play_song(2);

        pad_controller.add_setlist();
        assert_eq!(pad_controller.settings().active_setlist_index, 1);
        assert_eq!(pad_controller.current_song_index(), None);
        pad_controller.add_song();
        assert_eq!(pad_controller.settings().active_setlist().songs[0].pitch_class, 9);

        pad_controller.delete_active_setlist();
        pad_controller.delete_active_setlist();
        assert_eq!(pad_controller.settings().setlists.len(), 1);
        assert_eq!(pad_controller.settings().active_setlist().songs.len(), 3);
    }

    #[test]
    fn button_lights_follow_the_key_and_the_sound() {
        let (mut pad_controller, _) = controller_with_songs();
        pad_controller.toggle_learning(MidiMappableControl::Sound(SoundPreset::Organ));
        pad_controller.handle_midi_message("nanoKONTROL Studio", &[0xB0, 24, 127]);
        pad_controller.toggle_learning(MidiMappableControl::Key(0));
        pad_controller.handle_midi_message("nanoKONTROL Studio", &[0xB0, 46, 127]);
        pad_controller.handle_midi_message("nanoKONTROL Studio", &[0xB0, 46, 0]);
        pad_controller.cancel_learning();

        pad_controller.handle_midi_message("nanoKONTROL Studio", &[0xB0, 24, 127]);
        pad_controller.handle_midi_message("nanoKONTROL Studio", &[0xB0, 46, 127]);
        let button_lights = pad_controller.button_lights();
        assert_eq!(button_lights.get(&24), Some(&true));
        assert_eq!(button_lights.get(&46), Some(&true));

        pad_controller.stop();
        assert_eq!(pad_controller.button_lights().get(&46), Some(&false));
    }

    #[test]
    fn learned_sound_buttons_switch_the_sound() {
        let (mut pad_controller, _) = controller_with_songs();
        pad_controller.toggle_learning(MidiMappableControl::Sound(SoundPreset::Organ));
        pad_controller.handle_midi_message("nanoKONTROL Studio", &[0xB0, 50, 127]);
        pad_controller.toggle_learning(MidiMappableControl::Sound(SoundPreset::Warm));
        pad_controller.handle_midi_message("nanoKONTROL Studio", &[0xB0, 51, 127]);

        pad_controller.handle_midi_message("nanoKONTROL Studio", &[0xB0, 50, 127]);
        assert_eq!(pad_controller.settings().sound_preset, SoundPreset::Organ);
        pad_controller.handle_midi_message("nanoKONTROL Studio", &[0xB0, 50, 0]);
        assert_eq!(pad_controller.settings().sound_preset, SoundPreset::Organ);
        pad_controller.handle_midi_message("nanoKONTROL Studio", &[0xB0, 51, 127]);
        assert_eq!(pad_controller.settings().sound_preset, SoundPreset::Warm);
    }

    #[test]
    fn learned_buttons_step_through_the_setlist() {
        let (mut pad_controller, _) = controller_with_songs();
        pad_controller.toggle_learning(MidiMappableControl::NextSong);
        pad_controller.handle_midi_message("nanoKONTROL2", &[0xB0, 44, 127]);
        pad_controller.toggle_learning(MidiMappableControl::PreviousSong);
        pad_controller.handle_midi_message("nanoKONTROL2", &[0xB0, 43, 127]);

        pad_controller.handle_midi_message("nanoKONTROL2", &[0xB0, 44, 127]);
        pad_controller.handle_midi_message("nanoKONTROL2", &[0xB0, 44, 0]);
        pad_controller.handle_midi_message("nanoKONTROL2", &[0xB0, 44, 127]);
        assert_eq!(pad_controller.current_song_index(), Some(1));
        pad_controller.handle_midi_message("nanoKONTROL2", &[0xB0, 43, 127]);
        assert_eq!(pad_controller.current_song_index(), Some(0));
    }

    #[test]
    fn play_brings_back_the_last_key_and_chord_after_stop() {
        let (mut pad_controller, synth_target) = controller_with_songs();
        pad_controller.play_song(2);
        pad_controller.stop();
        assert_eq!(pad_controller.resume_pitch_class(), Some(9));

        pad_controller.resume();
        assert_eq!(pad_controller.playing_pitch_class(), Some(9));
        assert_eq!(published_target(&synth_target).chord_voicing, ChordVoicing::Minor);
        assert_eq!(pad_controller.sounding_song().map(|song| song.title.as_str()), Some("Prayer"));

        let generation_while_playing = published_target(&synth_target).voice_generation;
        pad_controller.resume();
        assert_eq!(published_target(&synth_target).voice_generation, generation_while_playing);
    }

    #[test]
    fn play_without_history_starts_the_setlist_or_does_nothing() {
        let (mut pad_controller, _) = controller_with_songs();
        assert_eq!(pad_controller.resume_pitch_class(), Some(7));
        pad_controller.toggle_playing();
        assert_eq!(pad_controller.current_song_index(), Some(0));
        pad_controller.toggle_playing();
        assert_eq!(pad_controller.playing_pitch_class(), None);

        let (mut empty_controller, _) = new_controller();
        assert_eq!(empty_controller.resume_pitch_class(), None);
        empty_controller.resume();
        assert_eq!(empty_controller.playing_pitch_class(), None);
    }

    #[test]
    fn a_learned_play_button_restarts_the_pad() {
        let (mut pad_controller, _) = new_controller();
        pad_controller.play_key(5);
        pad_controller.stop();
        pad_controller.toggle_learning(MidiMappableControl::Play);
        pad_controller.handle_midi_message("nanoKONTROL2", &[0xB0, 41, 127]);
        assert_eq!(pad_controller.playing_pitch_class(), None);

        pad_controller.handle_midi_message("nanoKONTROL2", &[0xB0, 41, 0]);
        pad_controller.handle_midi_message("nanoKONTROL2", &[0xB0, 41, 127]);
        assert_eq!(pad_controller.playing_pitch_class(), Some(5));
    }

    fn bright_song_sound() -> crate::settings::SongSound {
        crate::settings::SongSound {
            sound_preset: SoundPreset::Bright,
            slider_values: BTreeMap::from([
                (SliderControl::Brightness, 30.0),
                (SliderControl::Shimmer, 80.0),
                (SliderControl::Reverb, 90.0),
                (SliderControl::Movement, 10.0),
            ]),
        }
    }

    #[test]
    fn a_song_brings_its_own_sound_and_glides_into_it() {
        let (mut pad_controller, synth_target) = controller_with_songs();
        let mut song_with_sound = pad_controller.settings().active_setlist().songs[0].clone();
        song_with_sound.sound = Some(bright_song_sound());
        pad_controller.update_song(0, song_with_sound);
        pad_controller.set_slider_value(SliderControl::Volume, 55.0);

        pad_controller.play_song(0);
        let target_after_song = published_target(&synth_target);
        assert_eq!(target_after_song.sound_preset, SoundPreset::Bright);
        assert_eq!(target_after_song.brightness, 0.3);
        assert_eq!(target_after_song.reverb, 0.9);
        assert_eq!(target_after_song.control_glide_seconds, 3.0);
        assert_eq!(pad_controller.settings().slider_value(SliderControl::Volume), 55.0);

        // A song without its own sound keeps what is set.
        pad_controller.play_song(1);
        assert_eq!(published_target(&synth_target).sound_preset, SoundPreset::Bright);
        assert_eq!(pad_controller.settings().slider_value(SliderControl::Shimmer), 80.0);
    }

    #[test]
    fn only_the_preset_differing_still_crossfades_into_a_new_voice() {
        let (mut pad_controller, synth_target) = controller_with_songs();
        pad_controller.play_song(0);
        let generation_before = published_target(&synth_target).voice_generation;
        let mut song_with_sound = pad_controller.settings().active_setlist().songs[0].clone();
        song_with_sound.sound = Some(bright_song_sound());
        pad_controller.update_song(0, song_with_sound);

        pad_controller.play_song(0);
        assert_eq!(published_target(&synth_target).voice_generation, generation_before + 1);
    }

    #[test]
    fn knob_changes_are_temporary_until_saved_in_the_song() {
        let (mut pad_controller, _) = controller_with_songs();
        pad_controller.play_song(2);
        assert!(!pad_controller.has_unsaved_sound_change());
        pad_controller.save_sound_to_song(2);

        pad_controller.set_slider_value(SliderControl::Reverb, 20.0);
        assert!(pad_controller.has_unsaved_sound_change());
        pad_controller.play_song(0);
        pad_controller.play_song(2);
        assert_eq!(pad_controller.settings().slider_value(SliderControl::Reverb), 60.0);

        pad_controller.set_slider_value(SliderControl::Reverb, 20.0);
        pad_controller.save_sound_to_song(2);
        assert!(!pad_controller.has_unsaved_sound_change());
        pad_controller.clear_song_sound(2);
        assert_eq!(pad_controller.settings().active_setlist().songs[2].sound, None);
    }

    #[test]
    fn a_knob_takes_over_only_after_reaching_the_value_a_song_set() {
        let (mut pad_controller, synth_target) = controller_with_songs();
        // Brightness knob (CC 74) sits at about 80% and controls the sound.
        pad_controller.handle_midi_message("nanoKONTROL2", &[0xB0, 74, 0]);
        pad_controller.handle_midi_message("nanoKONTROL2", &[0xB0, 74, 102]);
        assert_eq!(pad_controller.settings().slider_value(SliderControl::Brightness), 80.0);

        let mut song_with_sound = pad_controller.settings().active_setlist().songs[0].clone();
        song_with_sound.sound = Some(bright_song_sound());
        pad_controller.update_song(0, song_with_sound);
        pad_controller.play_song(0);
        assert_eq!(pad_controller.knob_awaiting_pickup(SliderControl::Brightness), Some(80.0));

        // Turning down from 80% towards the song's 30% changes nothing until the knob gets there.
        pad_controller.handle_midi_message("nanoKONTROL2", &[0xB0, 74, 76]);
        assert_eq!(pad_controller.settings().slider_value(SliderControl::Brightness), 30.0);
        pad_controller.handle_midi_message("nanoKONTROL2", &[0xB0, 74, 32]);
        assert_eq!(pad_controller.settings().slider_value(SliderControl::Brightness), 25.0);
        assert_eq!(pad_controller.knob_awaiting_pickup(SliderControl::Brightness), None);
        assert_eq!(published_target(&synth_target).control_glide_seconds, QUICK_CONTROL_GLIDE_SECONDS);

        pad_controller.handle_midi_message("nanoKONTROL2", &[0xB0, 74, 64]);
        assert_eq!(pad_controller.settings().slider_value(SliderControl::Brightness), 50.0);
    }

    #[test]
    fn channel_and_input_filters_ignore_other_messages_but_still_report_them() {
        let (mut pad_controller, _) = new_controller();
        pad_controller.select_midi_channel(Some(1));
        pad_controller.select_midi_input(Some("Keyboard".to_string()));

        pad_controller.handle_midi_message("Keyboard", &[0x91, 60, 100]);
        assert_eq!(pad_controller.playing_pitch_class(), None);
        let midi_activity = pad_controller.last_midi_activity().expect("message is reported");
        assert!(!midi_activity.is_on_listened_channel);

        pad_controller.handle_midi_message("Other device", &[0x90, 60, 100]);
        assert_eq!(pad_controller.playing_pitch_class(), None);

        pad_controller.handle_midi_message("Keyboard", &[0x90, 60, 100]);
        assert_eq!(pad_controller.playing_pitch_class(), Some(0));
    }

    #[test]
    fn changing_the_sound_while_playing_rebuilds_the_voice() {
        let (mut pad_controller, synth_target) = new_controller();
        pad_controller.play_key(7);
        let generation_while_playing = published_target(&synth_target).voice_generation;

        pad_controller.select_chord_voicing(ChordVoicing::Minor);
        assert_eq!(published_target(&synth_target).voice_generation, generation_while_playing + 1);

        pad_controller.select_chord_voicing(ChordVoicing::Minor);
        assert_eq!(published_target(&synth_target).voice_generation, generation_while_playing + 1);
    }
}
