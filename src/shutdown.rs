use egui::{Context, ViewportCommand};
use signal_hook::{
    consts::{SIGHUP, SIGINT, SIGTERM},
    iterator::Signals,
};
use std::{io, process, thread, time::Duration};

/// How long the window gets to close before the program exits without it.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);

/// Closes the window when the program is told to stop: by a service manager
/// (SIGTERM), Ctrl+C (SIGINT) or the terminal closing (SIGHUP).  Without this,
/// those signals end the program on the spot.
pub fn close_on_signal(ctx: Context) -> io::Result<()> {
    let mut signals = Signals::new([SIGTERM, SIGINT, SIGHUP])?;
    thread::Builder::new()
        .name("signals".to_string())
        .spawn(move || {
            if let Some(signal) = signals.forever().next() {
                eprintln!("Received signal {signal}, closing");
                ctx.send_viewport_cmd(ViewportCommand::Close);
                // A display server that hangs or is gone must not hold up the
                // shutdown.  Every change has been saved already.
                thread::sleep(CLOSE_TIMEOUT);
                eprintln!("The window did not close in time, exiting");
                process::exit(0);
            }
        })?;
    Ok(())
}
