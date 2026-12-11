// Linux test driver for the SPK-05 Wayland probes: pointer and key input through KWin's
// org_kde_kwin_fake_input, which KWin only offers to trusted clients. The nested test KWin runs
// with KWIN_WAYLAND_NO_PERMISSION_CHECKS=1 so this tool may bind it.
//
//   spk05-wl-input drag <x> <y> <x> <y>    compositor coordinates
//   spk05-wl-input keys <code>...          evdev key codes, "29+19" for Ctrl+R

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("spk05-wl-input only runs on Linux");
    std::process::exit(2);
}

#[cfg(target_os = "linux")]
fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if let Err(err) = fake_input::run(&arguments) {
        eprintln!("spk05-wl-input {arguments:?}: {err}");
        std::process::exit(1);
    }
}

#[cfg(target_os = "linux")]
mod fake_input {
    use std::thread;
    use std::time::Duration;

    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::wl_registry::WlRegistry;
    use wayland_client::{Connection, Dispatch, QueueHandle};
    use wayland_protocols_plasma::fake_input::client::org_kde_kwin_fake_input::OrgKdeKwinFakeInput;

    const BUTTON_LEFT: u32 = 0x110;

    struct State;

    impl Dispatch<WlRegistry, GlobalListContents> for State {
        fn event(
            _: &mut Self,
            _: &WlRegistry,
            _: <WlRegistry as wayland_client::Proxy>::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<OrgKdeKwinFakeInput, ()> for State {
        fn event(
            _: &mut Self,
            _: &OrgKdeKwinFakeInput,
            _: <OrgKdeKwinFakeInput as wayland_client::Proxy>::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    pub fn run(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
        let connection = Connection::connect_to_env()?;
        let (globals, mut queue) = registry_queue_init::<State>(&connection)?;
        let fake_input: OrgKdeKwinFakeInput = globals.bind(&queue.handle(), 4..=5, ())?;
        fake_input.authenticate("spk05".into(), "SPK-05 input tests".into());
        let send = |pause_ms: u64| -> Result<(), Box<dyn std::error::Error>> {
            connection.flush()?;
            thread::sleep(Duration::from_millis(pause_ms));
            Ok(())
        };
        let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
        match arguments.as_slice() {
            ["drag", from_x, from_y, to_x, to_y] => {
                let (from_x, from_y): (f64, f64) = (from_x.parse()?, from_y.parse()?);
                let (to_x, to_y): (f64, f64) = (to_x.parse()?, to_y.parse()?);
                fake_input.pointer_motion_absolute(from_x, from_y);
                send(200)?;
                fake_input.button(BUTTON_LEFT, 1);
                send(200)?;
                for step in 1..=20 {
                    let fraction = step as f64 / 20.0;
                    fake_input.pointer_motion_absolute(
                        from_x + (to_x - from_x) * fraction,
                        from_y + (to_y - from_y) * fraction,
                    );
                    send(50)?;
                }
                send(300)?;
                fake_input.button(BUTTON_LEFT, 0);
                send(1000)?;
            }
            ["keys", codes @ ..] => {
                for combination in codes {
                    let keys = combination
                        .split('+')
                        .map(str::parse::<u32>)
                        .collect::<Result<Vec<_>, _>>()?;
                    for key in &keys {
                        fake_input.keyboard_key(*key, 1);
                        send(40)?;
                    }
                    for key in keys.iter().rev() {
                        fake_input.keyboard_key(*key, 0);
                        send(40)?;
                    }
                    send(150)?;
                }
            }
            _ => return Err("unknown command, see the top of the file".into()),
        }
        queue.roundtrip(&mut State)?;
        Ok(())
    }
}
