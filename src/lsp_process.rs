//! OS ownership for external language tools, shared by transport and installation.
//! Cleanup runs on workers while generation leases and staging directories are held.
use std::{
    io,
    process::{Child, Command, ExitStatus},
    thread::JoinHandle,
};

pub(crate) struct OwnedProcess {
    child: Child,
    tree: platform::Tree,
    watcher: Option<JoinHandle<()>>,
    finished: bool,
}

impl OwnedProcess {
    pub(crate) fn spawn(command: &mut Command) -> io::Result<Self> {
        let (child, tree) = platform::Tree::spawn(command)?;
        Ok(Self {
            child,
            tree,
            watcher: None,
            finished: false,
        })
    }

    pub(crate) fn child_mut(&mut self) -> &mut Child {
        &mut self.child
    }

    pub(crate) fn exited(&self) -> io::Result<bool> {
        self.tree.exited(&self.child)
    }

    /// Watch the leader separately from stdout. A descendant can inherit the
    /// pipe and keep it open after an unexpected leader exit.
    pub(crate) fn watch_exit(
        &mut self,
        notify: impl FnOnce(io::Result<()>) + Send + 'static,
    ) -> io::Result<()> {
        let wait = self.tree.exit_waiter(&self.child)?;
        self.watcher = Some(
            std::thread::Builder::new()
                .name("language-tool-exit".into())
                .spawn(move || notify(wait()))?,
        );
        Ok(())
    }

    pub(crate) fn terminate(&self) -> io::Result<()> {
        self.tree.terminate()
    }

    pub(crate) fn finish(mut self) -> io::Result<ExitStatus> {
        self.finish_inner()
    }

    fn finish_inner(&mut self) -> io::Result<ExitStatus> {
        // On Unix the unreaped leader reserves the process-group ID. Neither
        // the watchdog nor Drop may signal that group after the leader is reaped.
        let termination = self.terminate();
        if termination.is_err() {
            let _ = self.child.kill();
        }
        if let Some(watcher) = self.watcher.take() {
            let _ = watcher.join();
        }
        let status = self.child.wait();
        self.finished = true;
        termination?;
        self.tree.confirm_termination()?;
        status
    }
}

impl Drop for OwnedProcess {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.finish_inner();
        }
    }
}

#[cfg(unix)]
mod platform {
    use super::*;
    use std::os::unix::process::CommandExt;

    pub(super) struct Tree(libc::pid_t);

    impl Tree {
        pub(super) fn spawn(command: &mut Command) -> io::Result<(Child, Self)> {
            let child = command.process_group(0).spawn()?;
            let tree = Self(child.id() as libc::pid_t);
            Ok((child, tree))
        }

        fn observe(pid: libc::pid_t, flags: libc::c_int) -> io::Result<bool> {
            loop {
                // SAFETY: waitid fills a valid siginfo_t and WNOWAIT preserves
                // the leader's identity even after a natural exit.
                let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
                let result = unsafe {
                    libc::waitid(
                        libc::P_PID,
                        pid as libc::id_t,
                        &mut info,
                        libc::WEXITED | libc::WNOWAIT | flags,
                    )
                };
                if result == 0 {
                    return Ok(unsafe { info.si_pid() } != 0);
                }
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
        }

        pub(super) fn exited(&self, _: &Child) -> io::Result<bool> {
            Self::observe(self.0, libc::WNOHANG)
        }

        pub(super) fn exit_waiter(
            &self,
            _: &Child,
        ) -> io::Result<impl FnOnce() -> io::Result<()> + Send + use<>> {
            let pid = self.0;
            Ok(move || Self::observe(pid, 0).map(|_| ()))
        }

        pub(super) fn terminate(&self) -> io::Result<()> {
            // SAFETY: negative PID selects the dedicated group. The caller
            // still owns the unreaped group leader.
            if unsafe { libc::kill(-self.0, libc::SIGKILL) } == 0 {
                return Ok(());
            }
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ESRCH) {
                return Ok(());
            }
            #[cfg(target_os = "macos")]
            if error.raw_os_error() == Some(libc::EPERM) && self.group_has_only_exited_members() {
                return Ok(());
            }
            Err(error)
        }

        #[cfg(target_os = "macos")]
        fn group_has_only_exited_members(&self) -> bool {
            // Darwin skips zombies when signaling a process group. A group
            // containing only the unreaped leader can therefore report EPERM.
            // Check membership and exit state before distinguishing that from
            // a real permission failure. Keep the leader unreaped throughout.
            let mut members = [0; 64];
            // SAFETY: libproc receives a writable PID array and its byte size.
            let count = unsafe {
                libc::proc_listpgrppids(
                    self.0,
                    members.as_mut_ptr().cast(),
                    size_of_val(&members) as libc::c_int,
                )
            };
            if count <= 0 || count as usize >= members.len() {
                return false;
            }
            members[..count as usize].iter().all(|&pid| {
                // SAFETY: the initialized buffer matches PROC_PIDT_SHORTBSDINFO.
                let mut info: libc::proc_bsdshortinfo = unsafe { std::mem::zeroed() };
                let size = size_of_val(&info) as libc::c_int;
                let copied = unsafe {
                    libc::proc_pidinfo(
                        pid,
                        libc::PROC_PIDT_SHORTBSDINFO,
                        1,
                        (&raw mut info).cast(),
                        size,
                    )
                };
                copied == size && info.pbsi_pgid == self.0 as u32 && info.pbsi_status == libc::SZOMB
            })
        }

        pub(super) fn confirm_termination(&self) -> io::Result<()> {
            // POSIX lets this process reap its child. Orphaned group members
            // are reaped by the OS, potentially after the leader is collected.
            Ok(())
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{
        os::windows::{
            io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle},
            process::CommandExt,
        },
        time::{Duration, Instant},
    };
    use windows_sys::Win32::{
        Foundation::{
            ERROR_NO_MORE_FILES, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First,
                Thread32Next,
            },
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
                QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
            },
            Threading::{
                CREATE_NO_WINDOW, CREATE_SUSPENDED, GetProcessIdOfThread, INFINITE, OpenThread,
                ResumeThread, THREAD_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME,
                WaitForSingleObject,
            },
        },
    };

    pub(super) struct Tree(OwnedHandle);

    impl Tree {
        pub(super) fn spawn(command: &mut Command) -> io::Result<(Child, Self)> {
            // SAFETY: null attributes and name create a private,
            // non-inheritable unnamed job with an owned handle.
            let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let tree = Self(unsafe { OwnedHandle::from_raw_handle(job) });
            let limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
                BasicLimitInformation:
                    windows_sys::Win32::System::JobObjects::JOBOBJECT_BASIC_LIMIT_INFORMATION {
                        LimitFlags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                        ..Default::default()
                    },
                ..Default::default()
            };
            // SAFETY: the information class matches the initialized buffer.
            let configured = unsafe {
                SetInformationJobObject(
                    tree.handle(),
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of_val(&limits) as u32,
                )
            };
            if configured == 0 {
                return Err(io::Error::last_os_error());
            }

            let mut child = command
                .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
                .spawn()?;
            // SAFETY: both handles remain open. The primary thread cannot run
            // and spawn children until assignment and resume have succeeded.
            let assigned =
                unsafe { AssignProcessToJobObject(tree.handle(), child.as_raw_handle()) };
            let started = if assigned == 0 {
                Err(io::Error::last_os_error())
            } else {
                resume_primary_thread(&child)
            };
            if let Err(error) = started {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
            Ok((child, tree))
        }

        fn handle(&self) -> HANDLE {
            self.0.as_raw_handle()
        }

        pub(super) fn exited(&self, child: &Child) -> io::Result<bool> {
            wait(child.as_raw_handle(), 0)
        }

        pub(super) fn exit_waiter(
            &self,
            child: &Child,
        ) -> io::Result<impl FnOnce() -> io::Result<()> + Send + use<>> {
            let process = child.as_handle().try_clone_to_owned()?;
            Ok(move || wait(process.as_raw_handle(), INFINITE).map(|_| ()))
        }

        pub(super) fn terminate(&self) -> io::Result<()> {
            if unsafe { TerminateJobObject(self.handle(), 1) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub(super) fn confirm_termination(&self) -> io::Result<()> {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                let mut counts = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
                // SAFETY: the information class matches the writable buffer.
                if unsafe {
                    QueryInformationJobObject(
                        self.handle(),
                        JobObjectBasicAccountingInformation,
                        (&raw mut counts).cast(),
                        size_of_val(&counts) as u32,
                        std::ptr::null_mut(),
                    )
                } == 0
                {
                    return Err(io::Error::last_os_error());
                }
                if counts.ActiveProcesses == 0 {
                    return Ok(());
                }
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "Language tool job still has active processes",
                    ));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    fn wait(process: HANDLE, timeout: u32) -> io::Result<bool> {
        // SAFETY: callers hold the process handle throughout the wait.
        match unsafe { WaitForSingleObject(process, timeout) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(io::Error::last_os_error()),
        }
    }

    // Rust exposes the process handle on stable, but not the primary thread
    // handle. A CREATE_SUSPENDED child has one thread before its first resume.
    fn resume_primary_thread(child: &Child) -> io::Result<()> {
        // SAFETY: the snapshot and opened thread are uniquely owned handles.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
        let mut entry = THREADENTRY32::default();
        entry.dwSize = size_of_val(&entry) as u32;
        let mut found = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
        while found != 0 {
            if entry.th32OwnerProcessID == child.id() {
                let thread = unsafe {
                    OpenThread(
                        THREAD_QUERY_LIMITED_INFORMATION | THREAD_SUSPEND_RESUME,
                        0,
                        entry.th32ThreadID,
                    )
                };
                if thread.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
                // Verify ownership using the open thread and still-open process.
                if unsafe { GetProcessIdOfThread(thread.as_raw_handle()) } == child.id() {
                    if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                        return Err(io::Error::last_os_error());
                    }
                    return Ok(());
                }
            }
            entry.dwSize = size_of_val(&entry) as u32;
            found = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Suspended language tool has no primary thread",
            ));
        }
        Err(error)
    }
}
