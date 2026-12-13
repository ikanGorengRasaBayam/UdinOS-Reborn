// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use core::fmt::{self, Write};
use udin_shell::{parse_command, Command, ParseError};

use crate::{echo_console_text, framebuffer, memory, serial};

pub(crate) fn execute_line(input: &str, framebuffer_console_ready: &mut bool) {
    match parse_command(input) {
        Ok(None) => {}
        Ok(Some(Command::Help)) => {
            write_output(
                framebuffer_console_ready,
                "Built-in commands:\n  help   Show this list\n  clear  Clear framebuffer console\n  mem    Show free physical memory\n  uptime Show monotonic uptime\n",
            );
        }
        Ok(Some(Command::Clear)) => {
            serial::write_raw("shell: clear\n");
            if *framebuffer_console_ready {
                // SAFETY: The command runs on the sole console consumer with interrupts disabled.
                if let Err(reason) = unsafe { framebuffer::clear_console() } {
                    serial::write_raw("Framebuffer text console stopped: ");
                    serial::write_raw(reason);
                    serial::write_raw("\n");
                    *framebuffer_console_ready = false;
                }
            }
        }
        Ok(Some(Command::Memory)) => {
            // SAFETY: The kernel is single-core and this command runs with
            // interrupts disabled, serializing access to the PMM allocator.
            let available_pages = unsafe { memory::available_pages() };
            let available_mib = available_pages.saturating_mul(udin_ubp::PAGE_SIZE) / (1024 * 1024);
            let mut output = ShellOutput {
                framebuffer_console_ready,
            };
            let _ = writeln!(
                output,
                "PMM free frames: {}\nApproximate free RAM: {} MiB",
                available_pages, available_mib
            );
        }
        Ok(Some(Command::Uptime)) => {
            let snapshot = crate::time::monotonic_snapshot();
            let mut output = ShellOutput {
                framebuffer_console_ready,
            };
            let _ = writeln!(
                output,
                "Uptime: {} ms ({} PIT ticks)",
                snapshot.milliseconds, snapshot.pit_ticks
            );
        }
        Err(ParseError::UnknownCommand) => {
            write_output(
                framebuffer_console_ready,
                "Unknown command. Run 'help' for available commands.\n",
            );
        }
        Err(ParseError::UnexpectedArguments) => {
            write_output(
                framebuffer_console_ready,
                "Built-in commands do not accept arguments.\n",
            );
        }
        Err(_) => {
            write_output(framebuffer_console_ready, "Command syntax is invalid.\n");
        }
    }
}

fn write_output(framebuffer_console_ready: &mut bool, text: &str) {
    let mut output = ShellOutput {
        framebuffer_console_ready,
    };
    let _ = output.write_str(text);
}

struct ShellOutput<'a> {
    framebuffer_console_ready: &'a mut bool,
}

impl Write for ShellOutput<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        serial::write_raw(text);
        if *self.framebuffer_console_ready {
            echo_console_text(self.framebuffer_console_ready, text);
        }
        Ok(())
    }
}
