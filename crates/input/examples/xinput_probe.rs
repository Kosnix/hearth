//! Les 4 emplacements XInput tels que les voient les jeux (vraies manettes Xbox et copies des manettes
//! Sony) : `cargo run -p input --example xinput_probe`, Ctrl+C pour quitter.

use std::time::Duration;
use windows::Win32::UI::Input::XboxController::{XInputGetState, XINPUT_STATE};

fn main() {
    loop {
        let line: Vec<String> = (0..4u32)
            .map(|i| {
                let mut s = XINPUT_STATE::default();
                if unsafe { XInputGetState(i, &mut s) } != 0 {
                    return format!("J{}: —", i + 1);
                }
                let g = s.Gamepad;
                format!("J{}: btn {:04X} LT {:3} RT {:3} G ({:6},{:6}) D ({:6},{:6})", i + 1, g.wButtons.0, g.bLeftTrigger, g.bRightTrigger, g.sThumbLX, g.sThumbLY, g.sThumbRX, g.sThumbRY)
            })
            .collect();
        println!("{}", line.join(" | "));
        std::thread::sleep(Duration::from_millis(250));
    }
}
