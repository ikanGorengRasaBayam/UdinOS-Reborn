#![no_std]
#![no_main]

use core::ffi::CStr;

const INIT_PATH: &CStr = c"/sbin/init";
const SHELL_PATH: &CStr = c"/bin/udsh";
const DHCP_PATH: &CStr = c"/bin/dhcp";
const SHELL_ENV_PATH: &CStr = c"PATH=/bin:/sbin";
const SHELL_ENV_HOME: &CStr = c"HOME=/";
const SHELL_ENV_PWD: &CStr = c"PWD=/";
const WORKER_ARG: &CStr = c"--worker";
const WORKER_ENV: &CStr = c"UDIN_INIT_WORKER=1";
const TTY_WORKER_ARG: &CStr = c"--tty-worker";
const TTY_WORKER_ENV: &CStr = c"UDIN_INIT_TTY_WORKER=1";
const ORPHAN_WORKER_ARG: &CStr = c"--orphan-maker";
const ORPHAN_WORKER_ENV: &CStr = c"UDIN_INIT_ORPHAN_WORKER=1";

#[no_mangle]
pub extern "C" fn main(argc: usize, argv: *const *const u8, envp: *const *const u8) -> i32 {
    if matches_worker(argc, argv, envp, WORKER_ARG, WORKER_ENV) {
        return 0;
    }
    if matches_worker(argc, argv, envp, TTY_WORKER_ARG, TTY_WORKER_ENV) {
        return tty_read_worker();
    }
    if matches_worker(argc, argv, envp, ORPHAN_WORKER_ARG, ORPHAN_WORKER_ENV) {
        return orphan_maker_worker();
    }

    libudin::println!("udin-init: PID 1 startup");
    let mut status = 0;
    check_device("/dev/null", &mut status);
    check_device("/dev/zero", &mut status);
    check_device("/dev/tty", &mut status);
    check_file_roundtrip(&mut status);
    check_spawn_wait(&mut status);
    check_waitpid_any(&mut status);
    check_spawn_failures(&mut status);
    check_tty_blocking(&mut status);
    libudin::println!("udin-init: startup checks complete");
    if status != 0 {
        libudin::println!("udin-init: one or more non-fatal startup checks failed; continuing");
    }
    configure_network_dhcp();

    loop {
        let argv = [SHELL_PATH];
        let envp = [SHELL_ENV_PATH, SHELL_ENV_HOME, SHELL_ENV_PWD];
        let shell = match libudin::spawn_with_stdio(SHELL_PATH, &argv, &envp, [-1; 3]) {
            Ok(pid) => pid,
            Err(error) => {
                libudin::println!("udin-init: could not launch /bin/udsh (errno {})", error.0);
                return 1;
            }
        };
        libudin::println!("udin-init: launched /bin/udsh as PID {}", shell);
        match wait_for_shell(shell) {
            Ok(status) => {
                libudin::println!("udin-init: /bin/udsh exited with {}; restarting", status)
            }
            Err(error) => libudin::println!(
                "udin-init: /bin/udsh wait failed (errno {}); restarting",
                error.0
            ),
        }
        if libudin::sleep_ms(250).is_err() {
            return 1;
        }
    }
}

fn configure_network_dhcp() {
    let mut info = libudin::NetInfo::default();
    match libudin::net_info(&mut info) {
        Ok(()) if info.link_up != 0 => {}
        Ok(()) => return,
        Err(_) => return,
    }
    libudin::println!("udin-init: requesting DHCP lease");
    let arguments = [DHCP_PATH];
    let child = match libudin::spawn_with_stdio(DHCP_PATH, &arguments, &[], [-1; 3]) {
        Ok(child) => child,
        Err(error) => {
            libudin::println!(
                "udin-init: DHCP client could not start (errno {}); keeping current config",
                error.0
            );
            apply_network_fallback();
            return;
        }
    };
    loop {
        let mut status = 0;
        match libudin::waitpid(child, &mut status) {
            Ok(_) if status == 0 => {
                libudin::println!("udin-init: DHCP configuration applied");
                return;
            }
            Ok(_) => {
                libudin::println!("udin-init: DHCP unavailable; applying QEMU fallback config");
                apply_network_fallback();
                return;
            }
            Err(libudin::Errno(11)) => {
                if libudin::sleep_ms(20).is_err() {
                    return;
                }
            }
            Err(error) => {
                libudin::println!(
                    "udin-init: DHCP client wait failed (errno {}); applying QEMU fallback config",
                    error.0
                );
                apply_network_fallback();
                return;
            }
        }
    }
}

fn apply_network_fallback() {
    let fallback = libudin::NetConfig {
        ipv4: u32::from_be_bytes([10, 0, 2, 15]),
        netmask: u32::from_be_bytes([255, 255, 255, 0]),
        gateway: u32::from_be_bytes([10, 0, 2, 2]),
        dns_server: [10, 0, 2, 3],
    };
    if let Err(error) = libudin::net_config(&fallback) {
        libudin::println!(
            "udin-init: could not apply QEMU fallback network config (errno {})",
            error.0
        );
    }
}

fn wait_for_shell(shell: u64) -> Result<i32, libudin::Errno> {
    loop {
        let mut exit_code = 0;
        match libudin::waitpid(u64::MAX, &mut exit_code) {
            Ok(pid) if pid == shell => return Ok(exit_code),
            Ok(pid) => {
                libudin::println!("udin-init: reaped child {} (status {})", pid, exit_code);
            }
            Err(libudin::Errno(11)) => libudin::sleep_ms(50)?,
            Err(error) => return Err(error),
        }
    }
}

fn matches_worker(
    argc: usize,
    argv: *const *const u8,
    envp: *const *const u8,
    expected_argument: &CStr,
    expected_environment: &CStr,
) -> bool {
    if argc != 2 || argv.is_null() || envp.is_null() {
        return false;
    }
    // SAFETY: The kernel constructs null-terminated pointer arrays and strings
    // for the process initial stack.
    unsafe {
        CStr::from_ptr((*argv.add(1)).cast()).to_bytes() == expected_argument.to_bytes()
            && CStr::from_ptr((*envp).cast()).to_bytes() == expected_environment.to_bytes()
    }
}

fn check_device(path: &str, status: &mut i32) {
    let mut info = libudin::UdinStat::default();
    match libudin::stat(path, &mut info) {
        Ok(()) if info.file_type == libudin::FILE_TYPE_CHARACTER => {
            libudin::println!("udin-init: {}: ready", path);
        }
        Ok(()) => {
            libudin::println!("udin-init: {}: not a character device", path);
            *status = 1;
        }
        Err(error) => {
            libudin::println!("udin-init: {}: unavailable (errno {})", path, error.0);
            *status = 1;
        }
    }
}

fn check_file_roundtrip(status: &mut i32) {
    const DIRECTORY: &str = "/udin-init-check";
    const FILE: &str = "/udin-init-check/probe";
    const CONTENT: &[u8] = b"UdinOS user runtime";
    if libudin::mkdir(DIRECTORY).is_err() {
        libudin::println!("udin-init: VFS self-check mkdir failed");
        *status = 1;
        return;
    }
    let fd = match libudin::open(FILE, libudin::O_CREAT | libudin::O_RDWR, 0o600) {
        Ok(fd) => fd,
        Err(error) => {
            libudin::println!("udin-init: VFS self-check open failed (errno {})", error.0);
            let _ = libudin::rmdir(DIRECTORY);
            *status = 1;
            return;
        }
    };
    let mut buffer = [0; CONTENT.len()];
    let result = libudin::write(fd, CONTENT)
        .and_then(|written| {
            if written != CONTENT.len() {
                return Err(libudin::Errno(5));
            }
            libudin::lseek(fd, 0, libudin::SEEK_SET)?;
            libudin::read(fd, &mut buffer)
        })
        .and_then(|read| {
            if read == CONTENT.len() && buffer == CONTENT {
                Ok(())
            } else {
                Err(libudin::Errno(5))
            }
        });
    if let Err(error) = result {
        libudin::println!("udin-init: VFS self-check failed (errno {})", error.0);
        *status = 1;
    } else {
        libudin::println!("udin-init: VFS file roundtrip passed");
    }
    if libudin::close(fd).is_err()
        || libudin::unlink(FILE).is_err()
        || libudin::rmdir(DIRECTORY).is_err()
    {
        libudin::println!("udin-init: VFS self-check cleanup failed");
        *status = 1;
    }
}

fn check_spawn_wait(status: &mut i32) {
    let argv = [INIT_PATH, WORKER_ARG];
    let envp = [WORKER_ENV];
    let child = match libudin::spawn(INIT_PATH, &argv, &envp) {
        Ok(pid) => pid,
        Err(error) => {
            libudin::println!("udin-init: worker spawn failed (errno {})", error.0);
            *status = 1;
            return;
        }
    };
    let mut exit_code = -1;
    match libudin::waitpid(child, &mut exit_code) {
        Ok(reaped) => {
            if reaped != child || exit_code != 0 {
                libudin::println!(
                    "udin-init: worker wait mismatch (child {}, reaped {}, status {})",
                    child,
                    reaped,
                    exit_code
                );
                *status = 1;
            } else {
                libudin::println!("udin-init: spawn/waitpid passed");
            }
        }
        Err(error) => {
            libudin::println!("udin-init: waitpid failed (errno {})", error.0);
            *status = 1;
        }
    }
}

fn check_waitpid_any(status: &mut i32) {
    let argv = [INIT_PATH, ORPHAN_WORKER_ARG];
    let envp = [ORPHAN_WORKER_ENV];
    let child = match libudin::spawn(INIT_PATH, &argv, &envp) {
        Ok(child) => child,
        Err(error) => {
            libudin::println!(
                "udin-init: waitpid(-1) worker spawn failed (errno {})",
                error.0
            );
            *status = 1;
            return;
        }
    };
    let mut reaped_parent = false;
    let mut reaped_orphan = false;
    while !reaped_parent || !reaped_orphan {
        let mut exit_code = -1;
        match libudin::waitpid(u64::MAX, &mut exit_code) {
            Ok(reaped) if reaped == child && exit_code == 0 && !reaped_parent => {
                reaped_parent = true;
            }
            Ok(reaped) if reaped != child && exit_code == 0 && !reaped_orphan => {
                reaped_orphan = true;
            }
            Ok(_) => {
                libudin::println!("udin-init: waitpid(-1) returned an unexpected child");
                *status = 1;
                return;
            }
            Err(libudin::Errno(11)) => {
                if libudin::sleep_ms(10).is_err() {
                    *status = 1;
                    return;
                }
            }
            Err(error) => {
                libudin::println!("udin-init: waitpid(-1) failed (errno {})", error.0);
                *status = 1;
                return;
            }
        }
    }
    libudin::println!("udin-init: waitpid(-1) and orphan reparent passed");
}

fn orphan_maker_worker() -> i32 {
    let argv = [INIT_PATH, WORKER_ARG];
    let envp = [WORKER_ENV];
    match libudin::spawn(INIT_PATH, &argv, &envp) {
        Ok(_) => 0,
        Err(error) => {
            libudin::println!("udin-init: orphan worker spawn failed (errno {})", error.0);
            1
        }
    }
}

fn check_spawn_failures(status: &mut i32) {
    let missing = c"/udin-init-missing";
    let missing_argv = [missing];
    match libudin::spawn(missing, &missing_argv, &[]) {
        Err(libudin::Errno(2)) => {}
        _ => {
            libudin::println!("udin-init: missing executable did not return ENOENT");
            *status = 1;
        }
    }

    let invalid_path = "/udin-init-invalid";
    let fd = match libudin::open(invalid_path, libudin::O_CREAT | libudin::O_WRONLY, 0o600) {
        Ok(fd) => fd,
        Err(error) => {
            libudin::println!(
                "udin-init: could not create invalid ELF probe (errno {})",
                error.0
            );
            *status = 1;
            return;
        }
    };
    if libudin::write(fd, b"not ELF").is_err() || libudin::close(fd).is_err() {
        libudin::println!("udin-init: invalid ELF probe setup failed");
        let _ = libudin::unlink(invalid_path);
        *status = 1;
        return;
    }
    let invalid = c"/udin-init-invalid";
    let invalid_argv = [invalid];
    if !matches!(
        libudin::spawn(invalid, &invalid_argv, &[]),
        Err(libudin::Errno(22))
    ) {
        libudin::println!("udin-init: malformed ELF was not rejected with EINVAL");
        *status = 1;
    }
    let _ = libudin::unlink(invalid_path);

    // SAFETY: This intentionally supplies an invalid kernel-space pointer to
    // verify that the syscall rejects it before dereferencing user memory.
    if !matches!(
        unsafe { libudin::spawn_raw([0xffff_8000_0000_0000, 1, 0, 0, 0, 0]) },
        Err(libudin::Errno(14))
    ) {
        libudin::println!("udin-init: invalid spawn pointer was not rejected with EFAULT");
        *status = 1;
    }
    libudin::println!("udin-init: spawn negative cases passed");
}

fn check_tty_blocking(status: &mut i32) {
    let argv = [INIT_PATH, TTY_WORKER_ARG];
    let envp = [TTY_WORKER_ENV];
    let child = match libudin::spawn(INIT_PATH, &argv, &envp) {
        Ok(pid) => pid,
        Err(error) => {
            libudin::println!("udin-init: TTY worker spawn failed (errno {})", error.0);
            *status = 1;
            return;
        }
    };
    let mut exit_code = -1;
    match libudin::waitpid(child, &mut exit_code) {
        Ok(_) if exit_code == 0 => libudin::println!("udin-init: blocking TTY probe passed"),
        Ok(_) => {
            libudin::println!("udin-init: TTY worker exited with {}", exit_code);
            *status = 1;
        }
        Err(error) => {
            libudin::println!("udin-init: TTY waitpid failed (errno {})", error.0);
            *status = 1;
        }
    }
}

fn tty_read_worker() -> i32 {
    let mut buffer = [0; 32];
    libudin::println!("udin-init: waiting for canonical TTY input");
    match libudin::read(0, &mut buffer) {
        Ok(count) if &buffer[..count] == b"input\n" => 0,
        Ok(_) => 1,
        Err(error) => {
            libudin::println!("udin-init: TTY read failed (errno {})", error.0);
            1
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo<'_>) -> ! {
    libudin::println!("udin-init: panic");
    libudin::exit(127)
}
