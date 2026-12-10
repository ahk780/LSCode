//! Starting other programs without a window.
//!
//! On Windows a console program started by a process that has no console of its own gets a brand new
//! console window. LS Code's background service has no console, so every command, git call, hook and
//! MCP server it started flashed a terminal window on screen for a moment. `quiet()` tells Windows
//! not to make one. It changes nothing about what the program does or what LS Code reads from it.

pub trait Quiet {
    fn quiet(&mut self) -> &mut Self;
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

impl Quiet for std::process::Command {
    fn quiet(&mut self) -> &mut Self {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            self.creation_flags(CREATE_NO_WINDOW);
        }
        self
    }
}

impl Quiet for tokio::process::Command {
    fn quiet(&mut self) -> &mut Self {
        #[cfg(windows)]
        self.creation_flags(CREATE_NO_WINDOW);
        self
    }
}
