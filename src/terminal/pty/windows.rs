//! Windows owns one pseudoconsole and one kill-on-close Job Object per session.

use std::{
    ffi::{OsStr, OsString, c_void},
    fs::File,
    io,
    mem::{size_of, zeroed},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Component, Prefix},
    ptr::{null, null_mut},
};

use anyhow::{Context, Result, bail};
use windows_sys::Win32::{
    Foundation::{INVALID_HANDLE_VALUE, WAIT_OBJECT_0},
    System::{
        Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole},
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
        Pipes::CreatePipe,
        Threading::{
            CREATE_SUSPENDED, CreateProcessW, DeleteProcThreadAttributeList,
            EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE,
            InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION, ResumeThread,
            STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute,
            WaitForSingleObject,
        },
    },
};

use super::{
    super::{Shell, Size},
    Pty,
};

struct Console(HPCON);

impl Drop for Console {
    fn drop(&mut self) {
        // The output needs to be drained or closed while this call runs, notably before 24H2.
        unsafe { ClosePseudoConsole(self.0) };
    }
}

struct ProcessAttributes {
    ptr: LPPROC_THREAD_ATTRIBUTE_LIST,
    _storage: Vec<usize>,
}

impl ProcessAttributes {
    fn new(console: &Console) -> Result<Self> {
        let mut bytes = 0;
        // SAFETY: null list requests the required storage size; second call initializes it.
        unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes) };
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let ptr = storage.as_mut_ptr().cast();
        checked(unsafe { InitializeProcThreadAttributeList(ptr, 1, 0, &mut bytes) })?;
        let attributes = Self {
            ptr,
            _storage: storage,
        };

        // This attribute takes the pseudoconsole handle value as lpValue.
        checked(unsafe {
            UpdateProcThreadAttribute(
                ptr,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                console.0 as *const c_void,
                size_of::<HPCON>(),
                null_mut(),
                null(),
            )
        })?;
        Ok(attributes)
    }
}

impl Drop for ProcessAttributes {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.ptr) };
    }
}

pub(in crate::terminal) struct Control {
    job: Option<OwnedHandle>,
    console: Option<Console>,
    process: OwnedHandle,
}

impl Control {
    pub fn resize(&self, size: Size) -> Result<()> {
        let console = self.console.as_ref().context("Terminal is closed")?;
        hresult(unsafe { ResizePseudoConsole(console.0, coord(size)) })
    }

    pub fn exit_waiter(&self) -> Result<impl FnOnce() -> Result<String> + Send + use<>> {
        let process = self.process.try_clone()?;
        Ok(move || {
            // SAFETY: this worker owns a duplicate process handle throughout the wait.
            if unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) } != WAIT_OBJECT_0 {
                return Err(io::Error::last_os_error().into());
            }
            let mut code = 0;
            checked(unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) })?;
            Ok(format!("Shell exited ({code})"))
        })
    }

    pub fn close(&mut self) -> Result<()> {
        // Close only this session's job. The reader keeps processing output until pipe EOF.
        self.job.take();
        self.console.take();
        Ok(())
    }
}

pub(super) fn spawn(shell: &Shell, size: Size) -> Result<Pty> {
    let directory = working_directory(shell)?;
    let (incoming, writer) = pipe()?;
    let (reader, outgoing) = pipe()?;
    let mut handle = 0;
    hresult(unsafe {
        CreatePseudoConsole(
            coord(size),
            incoming.as_raw_handle(),
            outgoing.as_raw_handle(),
            0,
            &mut handle,
        )
    })?;
    let console = Console(handle);

    let job = job()?;
    let process = spawn_shell(shell, &directory, &console, &job)?;
    drop(incoming);
    drop(outgoing);

    Ok(Pty {
        control: Control {
            job: Some(job),
            console: Some(console),
            process,
        },
        reader: Box::new(File::from(reader)),
        writer: Box::new(File::from(writer)),
    })
}

fn pipe() -> Result<(OwnedHandle, OwnedHandle)> {
    let mut read = null_mut();
    let mut write = null_mut();
    checked(unsafe { CreatePipe(&mut read, &mut write, null(), 0) })?;
    // SAFETY: successful CreatePipe transferred ownership of both handles.
    Ok(unsafe {
        (
            OwnedHandle::from_raw_handle(read),
            OwnedHandle::from_raw_handle(write),
        )
    })
}

fn job() -> Result<OwnedHandle> {
    let raw = unsafe { CreateJobObjectW(null(), null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: this is a fresh, unnamed job handle with no inheritance.
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut limit = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limit.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    checked(unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limit).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    })?;
    Ok(job)
}

fn spawn_shell(
    shell: &Shell,
    directory: &[u16],
    console: &Console,
    job: &OwnedHandle,
) -> Result<OwnedHandle> {
    let attributes = ProcessAttributes::new(console)?;
    // SAFETY: zero is the Win32 default for all other STARTUPINFOEXW and process-info fields.
    let mut startup: STARTUPINFOEXW = unsafe { zeroed() };
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    // With redirected parent stdio, explicit invalid handles make the new console
    // assign its own standard streams rather than keeping the parent's pipes.
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
    startup.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
    startup.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
    startup.lpAttributeList = attributes.ptr;
    let mut info: PROCESS_INFORMATION = unsafe { zeroed() };
    let executable = wide(shell.executable.as_os_str());
    let mut command_line = command_line(shell);

    // Explicit executable and cwd fields prevent command-line or search-path ambiguity.
    // The program cannot run or spawn descendants until it belongs to its private job.
    checked(unsafe {
        CreateProcessW(
            executable.as_ptr(),
            command_line.as_mut_ptr(),
            null(),
            null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED,
            null(),
            directory.as_ptr(),
            &startup.StartupInfo,
            &mut info,
        )
    })?;
    // SAFETY: successful CreateProcessW returned two owned handles.
    let (process, thread) = unsafe {
        (
            OwnedHandle::from_raw_handle(info.hProcess),
            OwnedHandle::from_raw_handle(info.hThread),
        )
    };

    let assigned =
        checked(unsafe { AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle()) });
    let started = assigned.and_then(|()| {
        if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    });

    if let Err(error) = started {
        unsafe {
            TerminateProcess(process.as_raw_handle(), 1);
            WaitForSingleObject(process.as_raw_handle(), 5_000);
        }
        return Err(error).context("Could not start the shell inside its private job");
    }
    Ok(process)
}

fn command_line(shell: &Shell) -> Vec<u16> {
    let mut line = Vec::new();
    quote(&mut line, shell.executable.as_os_str());
    for argument in &shell.args {
        line.push(u16::from(b' '));
        quote(&mut line, OsStr::new(argument));
    }
    line.push(0);
    line
}

fn quote(line: &mut Vec<u16>, value: &OsStr) {
    // Encode an argument per Windows C runtime rules, including runs of backslashes before
    // literal quotes and the final wrapper quote. This also preserves native UTF-16 paths.
    const SLASH: u16 = b'\\' as u16;
    const QUOTE: u16 = b'"' as u16;
    line.push(QUOTE);
    let mut slashes = 0;
    for unit in value.encode_wide() {
        if unit == SLASH {
            slashes += 1;
            continue;
        }
        let count = if unit == QUOTE {
            slashes * 2 + 1
        } else {
            slashes
        };
        line.extend(std::iter::repeat_n(SLASH, count));
        line.push(unit);
        slashes = 0;
    }
    line.extend(std::iter::repeat_n(SLASH, slashes * 2));
    line.push(QUOTE);
}

fn working_directory(shell: &Shell) -> Result<Vec<u16>> {
    let directory = &shell.directory;
    let path = wide(directory.as_os_str());
    let prefix = directory.components().next().and_then(|component| {
        if let Component::Prefix(prefix) = component {
            Some(prefix.kind())
        } else {
            None
        }
    });
    let cmd = shell
        .executable
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("cmd.exe"));

    if cmd && matches!(prefix, Some(Prefix::UNC(..) | Prefix::VerbatimUNC(..))) {
        bail!(
            "Command Prompt requires a drive-letter working directory. Choose PowerShell or a mapped drive."
        );
    }

    if matches!(prefix, Some(Prefix::VerbatimDisk(_))) {
        // CMD treats the canonical verbatim spelling as a network path. Remove
        // its four prefix units without re-encoding the native filename, but
        // verify Win32 normalization still identifies the requested directory.
        let compatible = &path[4..];
        let ordinary = OsString::from_wide(&compatible[..compatible.len() - 1]);
        if std::fs::canonicalize(&ordinary).is_ok_and(|ordinary| ordinary == *directory) {
            return Ok(compatible.to_vec());
        }
        if cmd {
            bail!("Command Prompt cannot use this directory path. Choose PowerShell.");
        }
    }

    Ok(path)
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain([0]).collect()
}

fn coord(size: Size) -> COORD {
    COORD {
        X: size.columns as i16,
        Y: size.rows as i16,
    }
}

fn checked(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn hresult(result: i32) -> Result<()> {
    if result < 0 {
        bail!("Windows pseudoconsole failed (HRESULT {result:#010x})");
    }
    Ok(())
}
