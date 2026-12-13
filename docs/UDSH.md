# `udsh` and userland utilities

## Installed layout

The generated UdinFS image contains `/sbin/init`, `/bin/udsh`, and the
multi-call utility ELF `/bin/udbox`. The image builder installs copies of
`udbox` under `/bin/ls`, `/bin/cat`, `/bin/mkdir`, `/bin/rmdir`, `/bin/rm`,
`/bin/cp`, `/bin/mv`, `/bin/touch`, `/bin/stat`, `/bin/grep`, `/bin/wc`,
`/bin/uptime`, `/bin/uname`, and `/bin/echo`. Each alias dispatches by
`argv[0]`; no UdinFS hard-link or symlink support is assumed.

## Parsing and command lookup

The host-testable parser in `shared/shell` splits words on spaces, tabs, and
newlines. Single quotes preserve their contents literally; double quotes
expand variables and recognize `\"` and `\\`; an unquoted backslash escapes the
following character. `$NAME` expands from the shell environment and `$?`
expands to the previous foreground status. An unset variable expands to an
empty string. The parser recognizes `|`, `<`, `>`, `>>`, and a final `&`.
Unclosed quotes, trailing escapes, empty pipeline stages, duplicate redirects,
missing redirect targets, non-final background markers, and pipelines longer
than eight commands are rejected with a syntax diagnostic.

The shell checks built-ins first (`cd`, `pwd`, `export`, `unset`, `env`,
`echo`, `clear`, `exit`, and `help`). A command beginning with `/` or `./` is
resolved as an explicit path. Other commands are searched in `PATH`, defaulting
to `/bin:/sbin`. A command not found sets `$?` to 127; execution and file
errors produce a nonzero status.

The kernel accepts absolute VFS paths. `udsh` stores the session working
directory in `PWD`, normalizes relative arguments through
`libudin::path::resolve_path`, and validates `cd` targets as directories before
updating `PWD`. The current `PWD` and environment are copied into spawned
programs as `envp`.

## Redirection, pipelines, and background jobs

`< file` opens a read-only description; `> file` creates or truncates a
writable file; `>> file` creates or appends. The parent shell retains its own
descriptors and passes selected input/output descriptors to each child through
`SYS_SPAWN_STDIO`. A pipeline connects adjacent processes using `SYS_PIPE`.
Each child receives only its selected standard descriptors; the parent closes
its temporary pipe and redirection descriptors after spawning all stages.
Closing the final pipe writer provides EOF to readers, and closing the final
reader makes writes fail with `EPIPE`.

A final `&` returns to the prompt without waiting. Before each prompt, the
shell reaps available background children with nonblocking wait-any; it does
not busy-loop. Foreground pipelines wait for every stage and use the final
stage's exit status. Built-ins run in the shell for a single command; applets
such as `echo` are available as external commands when used in pipelines.

## Built-ins and applets

`cd [dir]` defaults to `HOME` (or `/`), and `pwd` prints the normalized
working directory. `export KEY=VALUE`, `unset KEY`, and `env` manage and print
the shell environment. `echo [-n]`, `clear`, `exit [code]`, and `help` provide
basic interactive commands.

The `/bin` applets are `ls [-l] [-a] [path]`, `cat [file...]`, `mkdir`,
`rmdir`, `rm`, `cp`, `mv`, `touch`, `stat`, `grep`, `wc [-l] [-w] [-c]`,
`uptime`, and `uname [-a]`. File copies use a 4096-byte buffer. `grep` and
`wc` accept standard input, allowing pipelines such as `cat file | grep word`.
`stat` reports inode, type, byte size, and 512-byte block count. `uptime`
reports the monotonic kernel clock in milliseconds.

This shell intentionally does not claim job control, globbing, command
substitution, command separators, permissions enforcement, or a full POSIX
shell grammar.

## PID 1 and fallback

After its runtime, VFS, device, and process self-checks pass, `/sbin/init`
starts `/bin/udsh` with console descriptors and waits while also reaping other
children. It restarts the shell after either normal or abnormal exit, with a
250 ms delay to prevent a fast-failing shell from consuming the CPU. Failure
to load the shell is reported by PID 1 and exits init, allowing the kernel's
controlled diagnostic fallback. Once the first user shell is launched, the
kernel's legacy command dispatcher no longer consumes submitted TTY lines;
canonical input remains available to user-space readers.

## Verification

`make test` covers parser syntax, quoting, expansion, redirection, pipelines,
and malformed input. `make user` builds the init, shell, and utility ELF files;
`make storage-image` installs them and runs `check_udinfs` without changing the
GPT image geometry. `make qemu-test` exercises shell startup, working
directory changes, file redirection, `cat`, `ls`, `cp`, a `grep` pipeline,
`wc`, `stat`, cleanup, uptime, nonzero `$?`, shell exit, and PID 1 respawn on
the configured APIC/NX, SMP, PIC/no-NX, and available KVM profiles.
