//! Lights the buttons of the chosen MIDI controller for the key and the sound that are
//! playing, so the player sees from the instrument what the pad is doing. This needs the
//! controller's LEDs set to external control (on Korg devices: LED Mode External).
//! Only the controller picked as the MIDI input gets messages; with "All inputs" nothing is sent.

use std::collections::BTreeMap;
use std::thread;
use std::time::{Duration, Instant};

use midir::{MidiOutput, MidiOutputConnection};

use crate::controller::{SharedController, lock_controller};

const CLIENT_NAME: &str = "Worship Pads LEDs";
const CONNECTION_NAME: &str = "worship-pads-leds";
const UPDATE_INTERVAL: Duration = Duration::from_millis(80);
const PORT_SCAN_INTERVAL: Duration = Duration::from_secs(2);
/// Sends every light again now and then, in case the controller was switched off and on.
const FULL_REFRESH_INTERVAL: Duration = Duration::from_secs(5);
const LIGHT_ON: u8 = 127;
const LIGHT_OFF: u8 = 0;

pub fn spawn_led_feedback(controller: SharedController) {
    thread::Builder::new()
        .name("led-feedback".to_string())
        .spawn(move || run_led_feedback(&controller))
        .expect("the LED feedback thread could not be started");
}

/// "nanoKONTROL Studio IN" becomes "nanokontrol studio", which also starts the name of its output.
pub fn device_base_name(input_name: &str) -> String {
    let lowercase_name = input_name.trim().to_lowercase();
    let without_direction = lowercase_name.strip_suffix(" in").unwrap_or(&lowercase_name);
    without_direction.trim().to_string()
}

fn connect_output(base_name: &str) -> Option<MidiOutputConnection> {
    let midi_output = MidiOutput::new(CLIENT_NAME).ok()?;
    let output_port = midi_output.ports().into_iter().find(|output_port| {
        midi_output
            .port_name(output_port)
            .is_ok_and(|port_name| port_name.to_lowercase().starts_with(base_name))
    })?;
    midi_output.connect(&output_port, CONNECTION_NAME).ok()
}

fn run_led_feedback(controller: &SharedController) {
    let mut connection: Option<(String, MidiOutputConnection)> = None;
    let mut lights_sent: BTreeMap<u8, bool> = BTreeMap::new();
    let mut last_port_scan: Option<Instant> = None;
    let mut last_full_refresh = Instant::now();

    loop {
        let (input_name, midi_channel, wanted_lights) = {
            let pad_controller = lock_controller(controller);
            (
                pad_controller.settings().midi_input_name.clone(),
                pad_controller.settings().midi_channel,
                pad_controller.button_lights(),
            )
        };
        let base_name = input_name.as_deref().map(device_base_name);

        let device_changed =
            connection.as_ref().is_some_and(|(connected_name, _)| base_name.as_ref() != Some(connected_name));
        if device_changed {
            connection = None;
        }

        if connection.is_none() {
            lights_sent.clear();
            let scan_is_due = last_port_scan.is_none_or(|scan_time| scan_time.elapsed() >= PORT_SCAN_INTERVAL);
            if let Some(base_name) = &base_name
                && scan_is_due
            {
                last_port_scan = Some(Instant::now());
                connection = connect_output(base_name).map(|output| (base_name.clone(), output));
            }
        }

        if let Some((_, output)) = &mut connection {
            if last_full_refresh.elapsed() >= FULL_REFRESH_INTERVAL {
                lights_sent.clear();
                last_full_refresh = Instant::now();
            }
            let channel_bits = midi_channel.map_or(0, |channel| channel.saturating_sub(1) & 0x0F);
            let mut sending_failed = false;
            for (controller_number, is_lit) in &wanted_lights {
                if lights_sent.get(controller_number) == Some(is_lit) {
                    continue;
                }
                let light_value = if *is_lit { LIGHT_ON } else { LIGHT_OFF };
                if output.send(&[0xB0 | channel_bits, *controller_number, light_value]).is_err() {
                    sending_failed = true;
                    break;
                }
                lights_sent.insert(*controller_number, *is_lit);
            }
            if sending_failed {
                connection = None;
            }
        }

        thread::sleep(UPDATE_INTERVAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_input_name_leads_to_the_output_name() {
        assert_eq!(device_base_name("nanoKONTROL Studio IN"), "nanokontrol studio");
        assert_eq!(device_base_name("nanoKONTROL2"), "nanokontrol2");
        assert!("nanoKONTROL Studio OUT".to_lowercase().starts_with(&device_base_name("nanoKONTROL Studio IN")));
    }
}
