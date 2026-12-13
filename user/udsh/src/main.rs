#![no_std]
#![no_main]

extern crate alloc;

use alloc::ffi::CString;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::ffi::CStr;
use libudin::env::Environment;
use libudin::path;
use udin_shell::{OutputRedirect, Pipeline, SimpleCommand};

const MAX_LINE: usize = 1024;
const MAX_PIPELINES: usize = 8;

#[no_mangle]
pub extern "C" fn main(_argc: usize, _argv: *const *const u8, envp: *const *const u8) -> i32 {
    // SAFETY: `_start` receives the kernel-created null-terminated envp vector.
    let mut environment = match unsafe { Environment::from_envp(envp) } {
        Ok(environment) => environment,
        Err(error) => {
            libudin::println!("udsh: invalid environment (errno {})", error.0);
            return 2;
        }
    };
    if environment.getenv("PATH").is_none() {
        let _ = environment.setenv("PATH", "/bin:/sbin", true);
    }
    if environment.getenv("PWD").is_none() {
        let _ = environment.setenv("PWD", "/", true);
    }
    if environment.getenv("HOME").is_none() {
        let _ = environment.setenv("HOME", "/", true);
    }
    let mut last_status = 0;
    let mut background_jobs = Vec::new();
    loop {
        reap_background(&mut background_jobs);
        libudin::print!("udin:{}$ ", path::cwd(&environment));
        let mut line = [0; MAX_LINE];
        let count = match libudin::read(0, &mut line) {
            Ok(count) => count,
            Err(error) => {
                libudin::println!("\nudsh: read failed (errno {})", error.0);
                return 1;
            }
        };
        if count == 0 {
            libudin::println!();
            return last_status;
        }
        let input = match core::str::from_utf8(&line[..count]) {
            Ok(input) => input.trim_end_matches(['\r', '\n']),
            Err(_) => {
                libudin::println!("udsh: command line is not valid UTF-8");
                last_status = 2;
                continue;
            }
        };
        let pipeline = match udin_shell::parse_line(input, last_status, |name| {
            if name == "?" {
                Some(last_status.to_string())
            } else {
                environment.getenv(name).map(ToString::to_string)
            }
        }) {
            Ok(Some(pipeline)) => pipeline,
            Ok(None) => continue,
            Err(error) => {
                libudin::println!("udsh: syntax error: {:?}", error);
                last_status = 2;
                continue;
            }
        };
        match execute(&pipeline, &mut environment, &mut background_jobs) {
            Execution::Status(status) => last_status = status,
            Execution::Exit(status) => return status,
        }
    }
}

enum Execution {
    Status(i32),
    Exit(i32),
}

fn execute(
    pipeline: &Pipeline,
    environment: &mut Environment,
    background_jobs: &mut Vec<u64>,
) -> Execution {
    if pipeline.commands.len() == 1 {
        let command = &pipeline.commands[0];
        if let Some(name) = command.arguments.first().map(String::as_str) {
            if is_builtin(name) {
                return run_builtin(command, environment);
            }
        }
    }

    if pipeline.commands.is_empty() || pipeline.commands.len() > MAX_PIPELINES {
        libudin::println!("udsh: unsupported pipeline length");
        return Execution::Status(2);
    }

    let mut pipes = Vec::new();
    for _ in 1..pipeline.commands.len() {
        let mut fds = [0; 2];
        if let Err(error) = libudin::pipe(&mut fds) {
            close_pipe_list(&pipes);
            libudin::println!("udsh: pipe failed (errno {})", error.0);
            return Execution::Status(1);
        }
        pipes.push(fds);
    }

    let mut redirects = Vec::new();
    let mut children = Vec::new();
    let env_strings = match environment.to_cstrings() {
        Ok(values) => values,
        Err(error) => {
            close_pipe_list(&pipes);
            libudin::println!("udsh: environment serialization failed (errno {})", error.0);
            return Execution::Status(1);
        }
    };
    let env_refs: Vec<&CStr> = env_strings.iter().map(|value| value.as_c_str()).collect();

    for (index, command) in pipeline.commands.iter().enumerate() {
        let (program, argv) = match resolve_command(command, environment) {
            Ok(resolved) => resolved,
            Err(error) => {
                libudin::println!(
                    "udsh: {}: command not found (errno {})",
                    command.arguments[0],
                    error.0
                );
                close_pipe_list(&pipes);
                close_redirects(&redirects);
                wait_children(&children);
                return Execution::Status(127);
            }
        };
        let argument_refs: Vec<&CStr> = argv.iter().map(|value| value.as_c_str()).collect();
        let mut stdio = [
            if index == 0 {
                -1
            } else {
                pipes[index - 1][0] as i64
            },
            if index + 1 == pipeline.commands.len() {
                -1
            } else {
                pipes[index][1] as i64
            },
            -1,
        ];
        if let Some(input) = &command.input {
            let resolved = match path::resolve_path(path::cwd(environment), input) {
                Ok(path) => path,
                Err(error) => {
                    libudin::println!("udsh: invalid input path (errno {})", error.0);
                    close_pipe_list(&pipes);
                    close_redirects(&redirects);
                    wait_children(&children);
                    return Execution::Status(1);
                }
            };
            match libudin::open(&resolved, libudin::O_RDONLY, 0) {
                Ok(fd) => {
                    redirects.push(fd);
                    stdio[0] = fd as i64;
                }
                Err(error) => {
                    libudin::println!("udsh: {}: open failed (errno {})", input, error.0);
                    close_pipe_list(&pipes);
                    close_redirects(&redirects);
                    wait_children(&children);
                    return Execution::Status(1);
                }
            }
        }
        if let Some((output, mode)) = command.output_path() {
            let resolved = match path::resolve_path(path::cwd(environment), output) {
                Ok(path) => path,
                Err(error) => {
                    libudin::println!("udsh: invalid output path (errno {})", error.0);
                    close_pipe_list(&pipes);
                    close_redirects(&redirects);
                    wait_children(&children);
                    return Execution::Status(1);
                }
            };
            let flags = libudin::O_WRONLY
                | libudin::O_CREAT
                | match mode {
                    OutputRedirect::Truncate => libudin::O_TRUNC,
                    OutputRedirect::Append => libudin::O_APPEND,
                };
            match libudin::open(&resolved, flags, 0o644) {
                Ok(fd) => {
                    redirects.push(fd);
                    stdio[1] = fd as i64;
                }
                Err(error) => {
                    libudin::println!("udsh: {}: open failed (errno {})", output, error.0);
                    close_pipe_list(&pipes);
                    close_redirects(&redirects);
                    wait_children(&children);
                    return Execution::Status(1);
                }
            }
        }
        match libudin::spawn_with_stdio(program.as_c_str(), &argument_refs, &env_refs, stdio) {
            Ok(pid) => children.push(pid),
            Err(error) => {
                libudin::println!("udsh: spawn failed (errno {})", error.0);
                close_pipe_list(&pipes);
                close_redirects(&redirects);
                wait_children(&children);
                return Execution::Status(1);
            }
        }
    }
    close_pipe_list(&pipes);
    close_redirects(&redirects);
    if pipeline.background {
        background_jobs.extend(children);
        return Execution::Status(0);
    }
    let mut status = 0;
    for child in children {
        let mut exit_code = 1;
        match libudin::waitpid(child, &mut exit_code) {
            Ok(_) => status = exit_code,
            Err(error) => {
                libudin::println!("udsh: waitpid failed (errno {})", error.0);
                status = 1;
            }
        }
    }
    Execution::Status(status)
}

fn resolve_command(
    command: &SimpleCommand,
    environment: &Environment,
) -> Result<(CString, Vec<CString>), libudin::Errno> {
    let command_name = command.arguments.first().ok_or(libudin::Errno(22))?;
    let candidate = if command_name.starts_with('/') || command_name.starts_with("./") {
        path::resolve_path(path::cwd(environment), command_name)?
    } else {
        let search = environment.getenv("PATH").unwrap_or("/bin:/sbin");
        let mut found = None;
        for directory in search.split(':') {
            let directory = if directory.is_empty() { "." } else { directory };
            let candidate = path::resolve_path(
                path::cwd(environment),
                &format!("{}/{}", directory.trim_end_matches('/'), command_name),
            )?;
            let mut stat = libudin::UdinStat::default();
            match libudin::stat(&candidate, &mut stat) {
                Ok(()) if stat.file_type == libudin::FILE_TYPE_REGULAR => {
                    found = Some(candidate);
                    break;
                }
                Ok(()) | Err(libudin::Errno(2)) => {}
                Err(error) => return Err(error),
            }
        }
        found.ok_or(libudin::Errno(2))?
    };
    let program = CString::new(candidate.clone()).map_err(|_| libudin::Errno(22))?;
    let mut arguments = Vec::new();
    arguments.push(CString::new(candidate).map_err(|_| libudin::Errno(22))?);
    for argument in command.arguments.iter().skip(1) {
        arguments.push(CString::new(argument.as_str()).map_err(|_| libudin::Errno(22))?);
    }
    Ok((program, arguments))
}

fn is_builtin(name: &str) -> bool {
    matches!(
        name,
        "cd" | "pwd" | "export" | "unset" | "env" | "echo" | "clear" | "exit" | "help"
    )
}

fn run_builtin(command: &SimpleCommand, environment: &mut Environment) -> Execution {
    let args = &command.arguments;
    let name = args[0].as_str();
    let output_fd = if let Some((path, mode)) = command.output_path() {
        let resolved = match path::resolve_path(path::cwd(environment), path) {
            Ok(path) => path,
            Err(error) => {
                libudin::println!("udsh: invalid redirection path (errno {})", error.0);
                return Execution::Status(1);
            }
        };
        let flags = libudin::O_WRONLY
            | libudin::O_CREAT
            | match mode {
                OutputRedirect::Truncate => libudin::O_TRUNC,
                OutputRedirect::Append => libudin::O_APPEND,
            };
        match libudin::open(&resolved, flags, 0o644) {
            Ok(fd) => Some(fd),
            Err(error) => {
                libudin::println!("udsh: redirection failed (errno {})", error.0);
                return Execution::Status(1);
            }
        }
    } else {
        None
    };
    let status = match name {
        "cd" => {
            let destination = args
                .get(1)
                .cloned()
                .or_else(|| environment.getenv("HOME").map(ToString::to_string))
                .unwrap_or_else(|| String::from("/"));
            match path::chdir(environment, &destination) {
                Ok(()) => 0,
                Err(error) => {
                    libudin::println!("cd: {}: errno {}", destination, error.0);
                    1
                }
            }
        }
        "pwd" => {
            write_output(output_fd.unwrap_or(1), path::cwd(environment).as_bytes());
            write_output(output_fd.unwrap_or(1), b"\n");
            0
        }
        "export" => {
            if args.len() < 2 {
                print_environment(environment);
                0
            } else {
                let mut status = 0;
                for assignment in args.iter().skip(1) {
                    let Some((key, value)) = assignment.split_once('=') else {
                        libudin::println!("export: expected KEY=VALUE");
                        status = 1;
                        continue;
                    };
                    if let Err(error) = environment.setenv(key, value, true) {
                        libudin::println!("export: invalid name (errno {})", error.0);
                        status = 1;
                    }
                }
                status
            }
        }
        "unset" => {
            let mut status = 0;
            for key in args.iter().skip(1) {
                if environment.unsetenv(key).is_err() {
                    status = 1;
                }
            }
            status
        }
        "env" => {
            print_environment_to(output_fd.unwrap_or(1), environment);
            0
        }
        "echo" => {
            let (items, newline) = if args.get(1).is_some_and(|arg| arg == "-n") {
                (&args[2..], false)
            } else {
                (&args[1..], true)
            };
            let mut failed = false;
            for (index, item) in items.iter().enumerate() {
                if index != 0 {
                    failed |= !write_output(output_fd.unwrap_or(1), b" ");
                }
                failed |= !write_output(output_fd.unwrap_or(1), item.as_bytes());
            }
            if newline {
                failed |= !write_output(output_fd.unwrap_or(1), b"\n");
            }
            i32::from(failed)
        }
        "clear" => {
            write_output(output_fd.unwrap_or(1), b"\x1b[2J\x1b[H");
            0
        }
        "exit" => {
            if args.len() > 2 {
                libudin::println!("exit: expected at most one status");
                if let Some(fd) = output_fd {
                    let _ = libudin::close(fd);
                }
                return Execution::Status(2);
            }
            let code = match args.get(1) {
                Some(value) => match value.parse::<i32>() {
                    Ok(code) => code,
                    Err(_) => {
                        libudin::println!("exit: status must be an integer");
                        if let Some(fd) = output_fd {
                            let _ = libudin::close(fd);
                        }
                        return Execution::Status(2);
                    }
                },
                None => 0,
            };
            if let Some(fd) = output_fd {
                let _ = libudin::close(fd);
            }
            return Execution::Exit(code);
        }
        "help" => {
            write_output(output_fd.unwrap_or(1), b"Built-ins: cd pwd export unset env echo clear exit help\nUtilities: ls cat mkdir rmdir rm cp mv touch stat grep wc uptime uname\n");
            0
        }
        _ => 127,
    };
    if let Some(fd) = output_fd {
        if let Err(error) = libudin::close(fd) {
            libudin::println!("udsh: close redirection failed (errno {})", error.0);
            return Execution::Status(1);
        }
    }
    Execution::Status(status)
}

fn print_environment(environment: &Environment) {
    print_environment_to(1, environment);
}

fn print_environment_to(fd: u64, environment: &Environment) {
    for (key, value) in environment.environ() {
        write_output(fd, format!("{key}={value}\n").as_bytes());
    }
}

fn write_output(fd: u64, bytes: &[u8]) -> bool {
    let mut written = 0;
    while written < bytes.len() {
        match libudin::write(fd, &bytes[written..]) {
            Ok(0) => {
                let message = format!("udsh: write to fd {} returned no progress\n", fd);
                let _ = libudin::write(2, message.as_bytes());
                return false;
            }
            Ok(count) => written += count,
            Err(error) => {
                let message = format!("udsh: write to fd {} failed (errno {})\n", fd, error.0);
                let _ = libudin::write(2, message.as_bytes());
                return false;
            }
        }
    }
    true
}

fn close_pipe_list(pipes: &[[u64; 2]]) {
    for pipe in pipes {
        let _ = libudin::close(pipe[0]);
        let _ = libudin::close(pipe[1]);
    }
}

fn close_redirects(redirects: &[u64]) {
    for descriptor in redirects {
        let _ = libudin::close(*descriptor);
    }
}

fn wait_children(children: &[u64]) {
    for child in children {
        let mut status = 0;
        let _ = libudin::waitpid(*child, &mut status);
    }
}

fn reap_background(jobs: &mut Vec<u64>) {
    loop {
        let mut status = 0;
        match libudin::waitpid(u64::MAX, &mut status) {
            Ok(pid) => {
                jobs.retain(|job| *job != pid);
            }
            Err(libudin::Errno(10 | 11)) => return,
            Err(error) => {
                libudin::println!("udsh: background waitpid failed (errno {})", error.0);
                return;
            }
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo<'_>) -> ! {
    libudin::println!("udsh: panic");
    libudin::exit(127)
}
