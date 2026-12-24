//! Everything the user can choose, with defaults and the ranges the controls work in.
//! Settings are saved between sessions, so every field falls back to its default when missing.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::i18n::Language;

pub const KEY_COUNT: u8 = 12;

/// Key names as worship musicians usually read them, with the enharmonic spelling next to it.
pub const KEY_LABELS: [(&str, &str); KEY_COUNT as usize] = [
    ("C", ""),
    ("D♭", "C♯"),
    ("D", ""),
    ("E♭", "D♯"),
    ("E", ""),
    ("F", ""),
    ("F♯", "G♭"),
    ("G", ""),
    ("A♭", "G♯"),
    ("A", ""),
    ("B♭", "A♯"),
    ("B", ""),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SoundPreset {
    #[default]
    Warm,
    Bright,
    Soft,
    Organ,
}

impl SoundPreset {
    pub const ALL: [Self; 4] = [Self::Warm, Self::Bright, Self::Soft, Self::Organ];

    pub fn label(self, language: Language) -> &'static str {
        match (self, language) {
            (Self::Warm, _) => "Warm",
            (Self::Bright, Language::English) => "Bright",
            (Self::Bright, Language::Dutch) => "Helder",
            (Self::Soft, Language::English) => "Soft",
            (Self::Soft, Language::Dutch) => "Zacht",
            (Self::Organ, Language::English) => "Organ",
            (Self::Organ, Language::Dutch) => "Orgel",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ChordVoicing {
    #[default]
    Open,
    Major,
    Minor,
    Sus2,
}

impl ChordVoicing {
    pub const ALL: [Self; 4] = [Self::Open, Self::Major, Self::Minor, Self::Sus2];

    pub fn label(self, language: Language) -> &'static str {
        match (self, language) {
            (Self::Open, _) => "1 – 5",
            (Self::Major, Language::English) => "Major",
            (Self::Major, Language::Dutch) => "Majeur",
            (Self::Minor, Language::English) => "Minor",
            (Self::Minor, Language::Dutch) => "Mineur",
            (Self::Sus2, _) => "Sus2",
        }
    }

    /// Written after the key name in a setlist: D, Dm, Dsus2.
    pub fn key_suffix(self) -> &'static str {
        match self {
            Self::Open | Self::Major => "",
            Self::Minor => "m",
            Self::Sus2 => "sus2",
        }
    }

    /// Semitones above the root. The open voicing has no third, so it fits both
    /// major and minor songs, which is what most worship pads do.
    pub fn intervals(self) -> &'static [u8] {
        match self {
            Self::Open => &[0, 7, 12, 19],
            Self::Major => &[0, 7, 12, 16, 19],
            Self::Minor => &[0, 7, 12, 15, 19],
            Self::Sus2 => &[0, 7, 12, 14, 19],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NoteMode {
    /// Pressing the sounding key again stops the pad.
    #[default]
    Toggle,
    /// Keys only switch; stopping goes through the stop button, CC or program change.
    Latch,
}

impl NoteMode {
    pub const ALL: [Self; 2] = [Self::Toggle, Self::Latch];

    pub fn label(self, language: Language) -> &'static str {
        match (self, language) {
            (Self::Toggle, Language::English) => "Key selects the key, again = stop",
            (Self::Toggle, Language::Dutch) => "Toets kiest toonsoort, nogmaals = stop",
            (Self::Latch, Language::English) => "Key selects the key, stop with Stop",
            (Self::Latch, Language::Dutch) => "Toets kiest toonsoort, stoppen via Stop",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SliderControl {
    Volume,
    Brightness,
    Shimmer,
    Reverb,
    Movement,
    FadeTime,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SliderRange {
    pub minimum: f32,
    pub maximum: f32,
    pub step: f32,
}

impl SliderControl {
    pub const ALL: [Self; 6] =
        [Self::Volume, Self::Brightness, Self::Shimmer, Self::Reverb, Self::Movement, Self::FadeTime];

    pub fn label(self, language: Language) -> &'static str {
        match (self, language) {
            (Self::Volume, _) => "Volume",
            (Self::Brightness, Language::English) => "Brightness",
            (Self::Brightness, Language::Dutch) => "Helderheid",
            (Self::Shimmer, _) => "Shimmer",
            (Self::Reverb, Language::English) => "Reverb",
            (Self::Reverb, Language::Dutch) => "Galm",
            (Self::Movement, Language::English) => "Movement",
            (Self::Movement, Language::Dutch) => "Beweging",
            (Self::FadeTime, Language::English) => "Fade time",
            (Self::FadeTime, Language::Dutch) => "Fade-tijd",
        }
    }

    pub fn range(self) -> SliderRange {
        match self {
            Self::FadeTime => SliderRange { minimum: 0.5, maximum: 10.0, step: 0.5 },
            _ => SliderRange { minimum: 0.0, maximum: 100.0, step: 1.0 },
        }
    }

    pub fn default_value(self) -> f32 {
        match self {
            Self::Volume => 80.0,
            Self::Brightness => 45.0,
            Self::Shimmer => 35.0,
            Self::Reverb => 60.0,
            Self::Movement => 40.0,
            Self::FadeTime => 3.0,
        }
    }

    pub fn format_value(self, slider_value: f32, language: Language) -> String {
        match self {
            Self::FadeTime => format!("{} s", language.format_decimal(slider_value)),
            _ => format!("{}%", slider_value.round()),
        }
    }

    /// Snaps to the slider's step and range, so stored and MIDI values always land on a real slider position.
    pub fn snap(self, slider_value: f32) -> f32 {
        if !slider_value.is_finite() {
            return self.default_value();
        }
        let slider_range = self.range();
        let stepped_value = (slider_value / slider_range.step).round() * slider_range.step;
        stepped_value.clamp(slider_range.minimum, slider_range.maximum)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum MidiMappableControl {
    Slider(SliderControl),
    Stop,
    /// A button that selects this key (pitch class 0 to 11), for controllers that only send CC.
    Key(u8),
    PreviousSong,
    NextSong,
    /// Brings back the key that sounded last.
    Play,
    /// A button that switches to this sound.
    Sound(SoundPreset),
}

impl MidiMappableControl {
    /// Everything in the mapping table. Keys are mapped on the key buttons instead.
    pub fn mapping_table_controls() -> impl Iterator<Item = Self> {
        SliderControl::ALL.into_iter().map(Self::Slider).chain([
            Self::Play,
            Self::Stop,
            Self::PreviousSong,
            Self::NextSong,
        ])
        .chain(SoundPreset::ALL.into_iter().map(Self::Sound))
    }

    pub fn label(self, language: Language) -> &'static str {
        match (self, language) {
            (Self::Slider(slider_control), _) => slider_control.label(language),
            (Self::Play, Language::English) => "Play (restart)",
            (Self::Play, Language::Dutch) => "Play (opnieuw starten)",
            (Self::Stop, Language::English) => "Stop (button/pedal)",
            (Self::Stop, Language::Dutch) => "Stop (knop/pedaal)",
            (Self::Key(pitch_class), _) => KEY_LABELS[usize::from(pitch_class % KEY_COUNT)].0,
            (Self::PreviousSong, Language::English) => "Previous song",
            (Self::PreviousSong, Language::Dutch) => "Vorig lied",
            (Self::NextSong, Language::English) => "Next song",
            (Self::NextSong, Language::Dutch) => "Volgend lied",
            (Self::Sound(SoundPreset::Warm), Language::English) => "Sound: Warm",
            (Self::Sound(SoundPreset::Warm), Language::Dutch) => "Klank: Warm",
            (Self::Sound(SoundPreset::Bright), Language::English) => "Sound: Bright",
            (Self::Sound(SoundPreset::Bright), Language::Dutch) => "Klank: Helder",
            (Self::Sound(SoundPreset::Soft), Language::English) => "Sound: Soft",
            (Self::Sound(SoundPreset::Soft), Language::Dutch) => "Klank: Zacht",
            (Self::Sound(SoundPreset::Organ), Language::English) => "Sound: Organ",
            (Self::Sound(SoundPreset::Organ), Language::Dutch) => "Klank: Orgel",
        }
    }
}

/// The sliders a song can bring along. Volume and fade time stay the same for the whole service.
pub const SONG_SOUND_SLIDERS: [SliderControl; 4] =
    [SliderControl::Brightness, SliderControl::Shimmer, SliderControl::Reverb, SliderControl::Movement];

/// The sound a song switches to when it starts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SongSound {
    pub sound_preset: SoundPreset,
    pub slider_values: BTreeMap<SliderControl, f32>,
}

impl Default for SongSound {
    fn default() -> Self {
        Self {
            sound_preset: SoundPreset::default(),
            slider_values: SONG_SOUND_SLIDERS
                .into_iter()
                .map(|slider_control| (slider_control, slider_control.default_value()))
                .collect(),
        }
    }
}

impl SongSound {
    pub fn slider_value(&self, slider_control: SliderControl) -> f32 {
        self.slider_values
            .get(&slider_control)
            .map(|stored_value| slider_control.snap(*stored_value))
            .unwrap_or_else(|| slider_control.default_value())
    }

    fn sanitized(mut self) -> Self {
        self.slider_values = SONG_SOUND_SLIDERS
            .into_iter()
            .map(|slider_control| (slider_control, self.slider_value(slider_control)))
            .collect();
        self
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SetlistSong {
    pub title: String,
    pub pitch_class: u8,
    pub chord_voicing: ChordVoicing,
    /// `None` keeps whatever sound is set when the song starts.
    pub sound: Option<SongSound>,
}

impl Default for SetlistSong {
    fn default() -> Self {
        Self { title: "New song".to_string(), pitch_class: 0, chord_voicing: ChordVoicing::default(), sound: None }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Setlist {
    pub name: String,
    pub songs: Vec<SetlistSong>,
}

impl Default for Setlist {
    fn default() -> Self {
        Self { name: "Setlist".to_string(), songs: Vec::new() }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub slider_values: BTreeMap<SliderControl, f32>,
    pub sound_preset: SoundPreset,
    pub chord_voicing: ChordVoicing,
    /// `None` listens to every MIDI input.
    pub midi_input_name: Option<String>,
    /// `None` listens to all channels, otherwise 1 to 16.
    pub midi_channel: Option<u8>,
    pub note_mode: NoteMode,
    pub controller_numbers: BTreeMap<MidiMappableControl, u8>,
    /// `None` follows the system default output.
    pub audio_output_name: Option<String>,
    /// Never empty after `sanitized`.
    pub setlists: Vec<Setlist>,
    pub active_setlist_index: usize,
    /// `None` follows the system language.
    pub language: Option<Language>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            slider_values: SliderControl::ALL
                .into_iter()
                .map(|slider_control| (slider_control, slider_control.default_value()))
                .collect(),
            sound_preset: SoundPreset::default(),
            chord_voicing: ChordVoicing::default(),
            midi_input_name: None,
            midi_channel: None,
            note_mode: NoteMode::default(),
            // Volume, mod wheel, reverb send and brightness are the General MIDI numbers most gear sends.
            controller_numbers: BTreeMap::from([
                (MidiMappableControl::Slider(SliderControl::Volume), 7),
                (MidiMappableControl::Slider(SliderControl::Brightness), 74),
                (MidiMappableControl::Slider(SliderControl::Shimmer), 1),
                (MidiMappableControl::Slider(SliderControl::Reverb), 91),
                (MidiMappableControl::Slider(SliderControl::Movement), 71),
                (MidiMappableControl::Slider(SliderControl::FadeTime), 73),
            ]),
            audio_output_name: None,
            setlists: vec![Setlist::default()],
            active_setlist_index: 0,
            language: None,
        }
    }
}

impl Settings {
    pub fn slider_value(&self, slider_control: SliderControl) -> f32 {
        self.slider_values
            .get(&slider_control)
            .map(|stored_value| slider_control.snap(*stored_value))
            .unwrap_or_else(|| slider_control.default_value())
    }

    /// Repairs values that came from an older or hand-edited settings file.
    pub fn sanitized(mut self) -> Self {
        for slider_control in SliderControl::ALL {
            let repaired_value = self.slider_value(slider_control);
            self.slider_values.insert(slider_control, repaired_value);
        }
        self.controller_numbers.retain(|mappable_control, controller_number| {
            let is_known_control =
                !matches!(mappable_control, MidiMappableControl::Key(pitch_class) if *pitch_class >= KEY_COUNT);
            is_known_control && *controller_number <= 127
        });
        if self.midi_channel.is_some_and(|midi_channel| !(1..=16).contains(&midi_channel)) {
            self.midi_channel = None;
        }
        if self.setlists.is_empty() {
            self.setlists.push(Setlist::default());
        }
        self.active_setlist_index = self.active_setlist_index.min(self.setlists.len() - 1);
        for setlist_song in self.setlists.iter_mut().flat_map(|setlist| setlist.songs.iter_mut()) {
            setlist_song.pitch_class %= KEY_COUNT;
            setlist_song.sound = setlist_song.sound.take().map(SongSound::sanitized);
        }
        self
    }

    pub fn active_setlist(&self) -> &Setlist {
        &self.setlists[self.active_setlist_index]
    }

    pub fn active_setlist_mut(&mut self) -> &mut Setlist {
        &mut self.setlists[self.active_setlist_index]
    }

    /// The sound as it is set right now, in the form a song stores it.
    pub fn current_song_sound(&self) -> SongSound {
        SongSound {
            sound_preset: self.sound_preset,
            slider_values: SONG_SOUND_SLIDERS
                .into_iter()
                .map(|slider_control| (slider_control, self.slider_value(slider_control)))
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapping_keeps_values_on_slider_steps_and_inside_the_range() {
        assert_eq!(SliderControl::FadeTime.snap(3.3), 3.5);
        assert_eq!(SliderControl::FadeTime.snap(0.0), 0.5);
        assert_eq!(SliderControl::Volume.snap(140.0), 100.0);
        assert_eq!(SliderControl::Volume.snap(f32::NAN), 80.0);
    }

    #[test]
    fn sanitizing_repairs_out_of_range_values() {
        let mut damaged_settings = Settings::default();
        damaged_settings.slider_values.insert(SliderControl::Reverb, 250.0);
        damaged_settings.slider_values.remove(&SliderControl::Shimmer);
        damaged_settings.midi_channel = Some(42);
        damaged_settings.controller_numbers.insert(MidiMappableControl::Stop, 200);

        let repaired_settings = damaged_settings.sanitized();

        assert_eq!(repaired_settings.slider_value(SliderControl::Reverb), 100.0);
        assert_eq!(repaired_settings.slider_value(SliderControl::Shimmer), 35.0);
        assert_eq!(repaired_settings.midi_channel, None);
        assert!(!repaired_settings.controller_numbers.contains_key(&MidiMappableControl::Stop));
    }

    #[test]
    fn sanitizing_always_leaves_a_valid_active_setlist() {
        let mut damaged_settings = Settings::default();
        damaged_settings.setlists.clear();
        damaged_settings.active_setlist_index = 5;
        let repaired_settings = damaged_settings.sanitized();
        assert_eq!(repaired_settings.setlists.len(), 1);
        assert_eq!(repaired_settings.active_setlist_index, 0);

        let mut settings_with_bad_song = Settings::default();
        settings_with_bad_song.setlists[0].songs.push(SetlistSong { pitch_class: 14, ..SetlistSong::default() });
        assert_eq!(settings_with_bad_song.sanitized().active_setlist().songs[0].pitch_class, 2);
    }

    #[test]
    fn fade_time_uses_the_decimal_sign_of_the_language() {
        assert_eq!(SliderControl::FadeTime.format_value(5.5, Language::Dutch), "5,5 s");
        assert_eq!(SliderControl::FadeTime.format_value(5.5, Language::English), "5.5 s");
        assert_eq!(SliderControl::Volume.format_value(80.0, Language::English), "80%");
    }
}
