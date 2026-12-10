//! WezTerm's POSIX PTY establishes a controlling terminal and shell session.
//! Closing the master sends a terminal hangup to its foreground job.

use std::{
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, BorrowedFd},
        unix::net::UnixStream,
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize};

use super::{
    super::{Shell, Size},
    Pty,
};

pub(in crate::terminal) struct Control {
    master: Option<Box<dyn MasterPty + Send>>,
    cancel: Option<UnixStream>,
    child: Box<dyn Child + Send + Sync>,
}

impl Control {
    pub fn resize(&self, size: Size) -> Result<()> {
        self.master
            .as_ref()
            .context("Terminal is closed")?
            .resize(pty_size(size))
    }

    pub fn exit_waiter(&self) -> Result<impl FnOnce() -> Result<String> + Send + use<>> {
        let pid = self.child.process_id().context("Shell has no process ID")?;
        Ok(move || {
            loop {
                let mut info = unsafe { std::mem::zeroed::<libc::siginfo_t>() };
                // SAFETY: WNOWAIT preserves the identity until the owner closes and reaps it.
                if unsafe {
                    libc::waitid(
                        libc::P_PID,
                        pid as libc::id_t,
                        &mut info,
                        libc::WEXITED | libc::WNOWAIT,
                    )
                } == 0
                {
                    return Ok(format!("Shell exited ({})", unsafe { info.si_status() }));
                }
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error.into());
                }
            }
        })
    }

    pub fn close(&mut self) -> Result<()> {
        if self.master.take().is_none() {
            return Ok(());
        }
        // Wake both I/O threads. Their final descriptor closes hang up the controlling tty.
        self.cancel.take();
        if self.child.try_wait()?.is_some() {
            return Ok(());
        }

        // Let job-control shells relay hangup before forcing the owned child down.
        // The child's unreaped identity prevents signalling a recycled process ID.
        if let Some(pid) = self.child.process_id() {
            // SAFETY: the PID is the direct child and has not been reaped.
            let _ = unsafe { libc::kill(pid as libc::pid_t, libc::SIGHUP) };
            let deadline = Instant::now() + Duration::from_millis(250);
            while Instant::now() < deadline {
                if self.child.try_wait()?.is_some() {
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(10));
            }
        }

        // The session may contain detached or independent process groups.
        // Force only the direct child, never a process selected by name or broad group.
        self.child.kill()?;
        self.child.wait()?;
        Ok(())
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

pub(super) fn spawn(shell: &Shell, size: Size) -> Result<Pty> {
    let pair = portable_pty::native_pty_system().openpty(pty_size(size))?;
    let (wake, cancel) = UnixStream::pair()?;
    let fd = pair
        .master
        .as_raw_fd()
        .context("Terminal master has no file descriptor")?;
    // SAFETY: the pair's master owns the descriptor while both duplicates are made.
    let fd = unsafe { BorrowedFd::borrow_raw(fd) };
    let reader = File::from(fd.try_clone_to_owned()?);
    let writer = File::from(fd.try_clone_to_owned()?);
    // Duplicate descriptors share the terminal file status. This lets a cancellable poll
    // precede each operation without a blocking read or write after readiness changes.
    let flags = unsafe { libc::fcntl(reader.as_raw_fd(), libc::F_GETFL) };
    if flags < 0
        || unsafe { libc::fcntl(reader.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
    {
        return Err(io::Error::last_os_error().into());
    }
    let reader = Cancellable {
        file: reader,
        cancel: wake.try_clone()?,
    };
    let writer = Cancellable {
        file: writer,
        cancel: wake,
    };

    let mut command = CommandBuilder::new(&shell.executable);
    command.args(&shell.args);
    command.cwd(&shell.directory);
    command.env("TERM", "xterm-256color");
    command.env("COLORTERM", "truecolor");
    let child = pair.slave.spawn_command(command)?;

    Ok(Pty {
        control: Control {
            master: Some(pair.master),
            cancel: Some(cancel),
            child,
        },
        reader: Box::new(reader),
        writer: Box::new(writer),
    })
}

fn pty_size(size: Size) -> PtySize {
    PtySize {
        rows: size.rows,
        cols: size.columns,
        pixel_width: size.cell_width.saturating_mul(size.columns),
        pixel_height: size.cell_height.saturating_mul(size.rows),
    }
}

struct Cancellable {
    file: File,
    cancel: UnixStream,
}

impl Cancellable {
    fn until_ready<T>(
        &mut self,
        interest: libc::c_short,
        mut io: impl FnMut(&mut File) -> io::Result<T>,
    ) -> io::Result<T> {
        let mut fds = [
            libc::pollfd {
                fd: self.file.as_raw_fd(),
                events: interest,
                revents: 0,
            },
            libc::pollfd {
                fd: self.cancel.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        loop {
            // SAFETY: poll receives two valid entries. The cancel pipe closes during teardown.
            if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) } < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            if fds[1].revents != 0 {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            match io(&mut self.file) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                    ) => {}
                result => return result,
            }
        }
    }
}

impl Read for Cancellable {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        self.until_ready(libc::POLLIN, |file| file.read(data))
    }
}

impl Write for Cancellable {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.until_ready(libc::POLLOUT, |file| file.write(data))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
