//! Interactive PTY sessions. The shell, parser and terminal grid have their own
//! lifecycle, wholly independent of document buffers and workspace restoration.

mod pty;

use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, MutexGuard},
    thread,
};

use alacritty_terminal::{
    Term,
    event::{Event, EventListener, WindowSize},
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{self, Osc52, TermMode, cell::Flags},
    vte::ansi::{Color, CursorShape, Processor, StdSyncHandler},
};
use anyhow::{Context, Result, bail};
use async_channel::{Receiver, Sender};

const MAX_COMBINING: usize = 24;
const MAX_INPUT: usize = 64 * 1024;
const MAX_INPUT_MESSAGES: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub columns: u16,
    pub rows: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

impl Size {
    pub fn new(columns: u16, rows: u16, cell_width: u16, cell_height: u16) -> Self {
        Self {
            columns: columns.clamp(2, 360),
            rows: rows.clamp(1, 120),
            cell_width,
            cell_height,
        }
    }

    fn window(self) -> WindowSize {
        WindowSize {
            num_lines: self.rows,
            num_cols: self.columns,
            cell_width: self.cell_width,
            cell_height: self.cell_height,
        }
    }
}

impl Default for Size {
    fn default() -> Self {
        Self::new(100, 14, 9, 20)
    }
}

impl Dimensions for Size {
    fn columns(&self) -> usize {
        self.columns.into()
    }

    fn screen_lines(&self) -> usize {
        self.rows.into()
    }

    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
}

#[derive(Clone)]
pub struct ShellRequest {
    pub choice: String,
    pub directory: PathBuf,
    pub config: crate::config::TerminalConfig,
}

struct Shell {
    executable: PathBuf,
    args: Vec<String>,
    directory: PathBuf,
}

impl ShellRequest {
    fn resolve(self) -> Result<Shell> {
        let config = self.config;
        if (self.choice.is_empty() || self.choice == "configured")
            && let Some(executable) = config.shell
        {
            return Ok(Shell {
                executable: resolve_executable(&executable)?,
                args: config.args,
                directory: self.directory,
            });
        }

        let (executable, args) = if cfg!(windows) {
            let names: &[&str] = match self.choice.as_str() {
                "" | "configured" => &["pwsh.exe", "powershell.exe", "cmd.exe"],
                "pwsh" => &["pwsh.exe"],
                "powershell" => &["powershell.exe"],
                "cmd" => &["cmd.exe"],
                _ => bail!("Choose pwsh, powershell, cmd, or configured"),
            };
            let executable = names
                .iter()
                .find_map(|name| resolve_executable(Path::new(name)).ok())
                .with_context(|| {
                    format!("No installed terminal shell found for {}", names.join(", "))
                })?;
            let args = if executable
                .file_name()
                .unwrap_or_default()
                .eq_ignore_ascii_case("cmd.exe")
            {
                vec!["/d".into()]
            } else {
                Vec::new()
            };
            (executable, args)
        } else {
            if !matches!(self.choice.as_str(), "" | "configured" | "shell") {
                bail!("Choose shell or configured");
            }
            let shell = std::env::var_os("SHELL")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/bin/sh"));
            (resolve_executable(&shell)?, Vec::new())
        };

        Ok(Shell {
            executable,
            args,
            directory: self.directory,
        })
    }
}

fn resolve_executable(path: &Path) -> Result<PathBuf> {
    let candidate = |p: &Path| {
        if cfg!(windows) && p.extension().is_none() {
            p.with_extension("exe")
        } else {
            p.to_owned()
        }
    };
    let is_executable = |p: &Path| {
        (!cfg!(windows)
            || p.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")))
            && p.is_file()
    };
    if path.is_absolute() {
        let executable = candidate(path);
        if is_executable(&executable) {
            return Ok(executable);
        }
    } else if path.components().count() == 1 {
        let mut paths = std::env::var_os("PATH")
            .as_ref()
            .map(|value| std::env::split_paths(value).collect::<Vec<_>>())
            .unwrap_or_default();
        #[cfg(windows)]
        if let Some(system) = std::env::var_os("SystemRoot").map(PathBuf::from) {
            paths.push(system.join("System32"));
            paths.push(system.join("System32/WindowsPowerShell/v1.0"));
        }
        #[cfg(not(windows))]
        paths.push(PathBuf::from("/bin"));
        if let Some(executable) = paths
            .into_iter()
            .filter(|dir| dir.is_absolute())
            .map(|dir| candidate(&dir.join(path)))
            .find(|p| is_executable(p))
        {
            return Ok(executable);
        }
    }
    bail!("Cannot find shell executable {}", path.display())
}

#[derive(Clone, Debug)]
pub enum Status {
    Starting,
    Running,
    Exited(String),
    Failed(String),
}

impl Status {
    pub fn live(&self) -> bool {
        matches!(self, Self::Starting | Self::Running)
    }
}

#[derive(Clone, Debug)]
pub struct Cell {
    pub row: usize,
    pub column: usize,
    pub symbol: char,
    pub combining: Vec<char>,
    pub foreground: Color,
    pub background: Color,
    pub flags: Flags,
    pub selected: bool,
}

pub struct Frame {
    pub cells: Vec<Cell>,
    pub cursor: Option<(usize, usize, CursorShape)>,
    pub size: Size,
    pub mode: TermMode,
}

#[derive(Clone)]
struct Replies {
    input: Sender<Vec<u8>>,
    size: Arc<Mutex<Size>>,
}

impl EventListener for Replies {
    fn send_event(&self, event: Event) {
        let reply = match event {
            Event::PtyWrite(reply) => reply,
            Event::TextAreaSizeRequest(format) => format(lock(&self.size).window()),
            // Shell output has no authority over the editor clipboard, titles, or links.
            _ => return,
        };
        if !reply.is_empty() && reply.len() <= MAX_INPUT {
            let _ = self.input.try_send(reply.into_bytes());
        }
    }
}

type Grid = Term<Replies>;

#[derive(Default)]
struct ControlState {
    close: bool,
    exit: Option<Result<String>>,
    size: Option<Size>,
}

#[derive(Default)]
struct Commands {
    state: Mutex<ControlState>,
    changed: Condvar,
}

impl Commands {
    fn update(&self, edit: impl FnOnce(&mut ControlState)) {
        edit(&mut lock(&self.state));
        self.changed.notify_one();
    }
}

pub struct Session {
    grid: Arc<Mutex<Grid>>,
    size: Arc<Mutex<Size>>,
    input: Sender<Vec<u8>>,
    commands: Arc<Commands>,
    status: Arc<Mutex<Status>>,
    closed: Receiver<()>,
}

impl Session {
    pub fn open(request: ShellRequest, size: Size) -> Result<(Self, Receiver<()>)> {
        let (input, writes) = async_channel::bounded(MAX_INPUT_MESSAGES);
        let (wake, updates) = async_channel::bounded(1);
        let (done, closed) = async_channel::bounded(1);
        let commands = Arc::new(Commands::default());
        let status = Arc::new(Mutex::new(Status::Starting));
        let size = Arc::new(Mutex::new(size));
        let replies = Replies {
            input: input.clone(),
            size: size.clone(),
        };
        let term = term::Config {
            scrolling_history: request.config.scrollback,
            osc52: Osc52::Disabled,
            kitty_keyboard: false,
            ..term::Config::default()
        };
        let grid = Arc::new(Mutex::new(Term::new(term, &*lock(&size), replies)));
        let worker = Worker {
            grid: grid.clone(),
            size: size.clone(),
            commands: commands.clone(),
            status: status.clone(),
            wake,
        };

        thread::Builder::new()
            .name("terminal-session".into())
            .spawn(move || {
                let result = worker.run(request, writes);
                let final_status = match result {
                    Ok(message) => Status::Exited(message),
                    Err(error) => Status::Failed(format!("{error:#}")),
                };
                *lock(&worker.status) = final_status;
                let _ = worker.wake.try_send(());
                drop(done);
            })?;

        Ok((
            Self {
                grid,
                size,
                input,
                commands,
                status,
                closed,
            },
            updates,
        ))
    }

    pub fn close(&self) -> Receiver<()> {
        self.input.close();
        self.commands.update(|state| state.close = true);
        self.closed.clone()
    }

    pub fn status(&self) -> Status {
        lock(&self.status).clone()
    }

    pub fn resize(&self, size: Size) {
        self.commands.update(|state| state.size = Some(size));
    }

    pub fn write(&self, bytes: Vec<u8>) -> Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        if bytes.len() > MAX_INPUT {
            bail!("Terminal input exceeds 64 KiB");
        }
        self.input.try_send(bytes).map_err(|error| {
            if error.is_full() {
                anyhow::anyhow!("Terminal input is busy. Try again.")
            } else {
                anyhow::anyhow!("Terminal session is closed")
            }
        })
    }

    pub fn frame(&self) -> Option<Frame> {
        let grid = self.grid.try_lock().ok()?;
        let size = *lock(&self.size);
        let view = grid.renderable_content();
        let offset = view.display_offset as i32;
        let cursor = (view.cursor.shape != CursorShape::Hidden)
            .then(|| {
                let row = view.cursor.point.line.0 + offset;
                (row as usize, view.cursor.point.column.0, view.cursor.shape)
            })
            .filter(|(row, _, _)| *row < usize::from(size.rows));
        let cells = view
            .display_iter
            .map(|indexed| Cell {
                row: (indexed.point.line.0 + offset) as usize,
                column: indexed.point.column.0,
                symbol: indexed.cell.c,
                combining: indexed
                    .cell
                    .zerowidth()
                    .map_or_else(Vec::new, |marks| marks.to_vec()),
                foreground: indexed.cell.fg,
                background: indexed.cell.bg,
                flags: indexed.cell.flags,
                selected: view
                    .selection
                    .is_some_and(|range| range.contains(indexed.point)),
            })
            .collect();

        Some(Frame {
            cells,
            cursor,
            size,
            mode: view.mode,
        })
    }

    pub fn scroll(&self, lines: i32) {
        if let Ok(mut grid) = self.grid.try_lock() {
            grid.scroll_display(Scroll::Delta(lines));
        }
    }

    pub fn scroll_to_bottom(&self) {
        if let Ok(mut grid) = self.grid.try_lock() {
            grid.scroll_display(Scroll::Bottom);
        }
    }

    pub fn select(&self, row: usize, column: usize, end: bool, extend: bool) {
        if let Ok(mut grid) = self.grid.try_lock() {
            let row = row.min(grid.screen_lines() - 1);
            let column = column.min(grid.columns() - 1);
            let point = Point::new(
                Line(row as i32 - grid.grid().display_offset() as i32),
                Column(column),
            );
            let side = if end { Side::Right } else { Side::Left };
            match (extend, &mut grid.selection) {
                (true, Some(selection)) => selection.update(point, side),
                _ => grid.selection = Some(Selection::new(SelectionType::Simple, point, side)),
            }
        }
    }

    pub fn copy_selection(&self) -> Option<String> {
        self.grid.try_lock().ok()?.selection_to_string()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.close();
    }
}

struct Worker {
    grid: Arc<Mutex<Grid>>,
    size: Arc<Mutex<Size>>,
    commands: Arc<Commands>,
    status: Arc<Mutex<Status>>,
    wake: Sender<()>,
}

impl Worker {
    fn run(&self, request: ShellRequest, writes: Receiver<Vec<u8>>) -> Result<String> {
        if lock(&self.commands.state).close {
            return Ok("Terminal closed".into());
        }

        let shell = request.resolve()?;
        let size = *lock(&self.size);
        let pty::Pty {
            mut control,
            reader,
            writer,
        } = pty::spawn(&shell, size).with_context(|| {
            format!(
                "Could not open {} in {}",
                shell.executable.display(),
                shell.directory.display()
            )
        })?;

        thread::scope(|scope| {
            // Start the reader first, because ConPTY teardown can wait on draining output.
            let reader_grid = self.grid.clone();
            let reader_wake = self.wake.clone();
            let read = thread::Builder::new()
                .name("terminal-read".into())
                .spawn_scoped(scope, move || {
                    read_output(reader, &reader_grid, &reader_wake);
                })?;

            let session = (|| {
                let wait = control.exit_waiter()?;
                let commands = self.commands.clone();
                thread::Builder::new()
                    .name("terminal-exit".into())
                    .spawn_scoped(scope, move || {
                        let result = wait();
                        commands.update(|state| state.exit = Some(result));
                    })?;

                let pending = writes.clone();
                thread::Builder::new()
                    .name("terminal-write".into())
                    .spawn_scoped(scope, move || {
                        write_input(writer, &pending);
                    })?;

                *lock(&self.status) = Status::Running;
                let _ = self.wake.try_send(());
                self.event_loop(&control)
            })();

            writes.close();
            // The reader is still live while close drains ConPTY and revokes POSIX I/O.
            let cleanup = control.close();
            let _ = read.join();
            cleanup?;
            session
        })
    }

    fn event_loop(&self, control: &pty::Control) -> Result<String> {
        loop {
            let mut state = lock(&self.commands.state);
            while !state.close && state.exit.is_none() && state.size.is_none() {
                state = self
                    .commands
                    .changed
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            if state.close {
                return Ok("Terminal closed".into());
            }
            if let Some(exit) = state.exit.take() {
                return exit;
            }
            let size = state.size.take();
            drop(state);

            if let Some(size) = size {
                control.resize(size)?;
                let mut grid = lock(&self.grid);
                grid.resize(size);
                *lock(&self.size) = size;
                let _ = self.wake.try_send(());
            }
        }
    }
}

fn read_output(mut reader: impl Read, grid: &Mutex<Grid>, wake: &Sender<()>) {
    let mut output = Output::default();
    let mut bytes = [0; 8 * 1024];
    loop {
        match reader.read(&mut bytes) {
            Ok(0) => break,
            Ok(count) => {
                output.feed(&bytes[..count], &mut lock(grid));
                let _ = wake.try_send(());
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

#[derive(Default)]
struct Output {
    parser: Processor<StdSyncHandler>,
    strings: Strings,
    buffer: Vec<u8>,
}

impl Output {
    fn feed(&mut self, bytes: &[u8], grid: &mut Grid) {
        use unicode_width::UnicodeWidthChar as _;

        self.strings.append(bytes, &mut self.buffer);
        // Keep only an incomplete UTF-8 scalar for the next chunk. The parser sees
        // all other bytes in order, including invalid UTF-8 and split CSI sequences.
        let end = complete_utf8_prefix(&self.buffer);
        let mut start = 0;
        for chunk in self.buffer[..end].utf8_chunks() {
            let text = chunk.valid();
            let mut plain = 0;
            for (index, ch) in text.char_indices() {
                if ch.width() != Some(0) {
                    continue;
                }
                self.parser.advance(grid, &text.as_bytes()[plain..index]);
                self.parser.stop_sync(grid);
                plain = index + ch.len_utf8();
                self.parser.advance(grid, &text.as_bytes()[index..plain]);
                trim_combining_at_cursor(grid);
            }
            self.parser.advance(grid, &text.as_bytes()[plain..]);
            self.parser.advance(grid, chunk.invalid());
            start += text.len() + chunk.invalid().len();
        }
        // Synchronized updates are batched by the host. A shell which never
        // sends the corresponding end sequence cannot freeze the terminal.
        self.parser.stop_sync(grid);
        self.buffer.drain(..start);
    }
}

fn complete_utf8_prefix(bytes: &[u8]) -> usize {
    let suffix = bytes.len().saturating_sub(4);
    let Some(last_start) = bytes[suffix..].iter().rposition(|byte| byte & 0xc0 != 0x80) else {
        return bytes.len();
    };
    let trailing = suffix + last_start;
    if std::str::from_utf8(&bytes[trailing..]).is_err_and(|error| error.error_len().is_none()) {
        trailing
    } else {
        bytes.len()
    }
}

fn trim_combining_at_cursor(terminal: &mut Grid) {
    let grid = terminal.grid_mut();
    let cursor = grid.cursor.point;
    // The engine adds a zero-width scalar to the preceding glyph or the current
    // wrap-pending cell. A wide glyph may have a spacer between it and the cursor.
    for column in cursor.column.0.saturating_sub(2)..=cursor.column.0 {
        let cell = &mut grid[cursor.line][Column(column)];
        if let Some(marks) = cell.zerowidth().filter(|marks| marks.len() > MAX_COMBINING) {
            let mut retained = ['\0'; MAX_COMBINING];
            retained.copy_from_slice(&marks[..MAX_COMBINING]);
            let (glyph, flags) = (cell.c, cell.flags);
            cell.clear_wide();
            cell.c = glyph;
            cell.flags = flags;
            for mark in retained {
                cell.push_zerowidth(mark);
            }
        }
    }
}

fn write_input(mut writer: impl Write, input: &Receiver<Vec<u8>>) {
    while let Ok(bytes) = input.recv_blocking() {
        if input.is_closed() || writer.write_all(&bytes).is_err() {
            break;
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The engine's OSC buffer grows until a terminator. FilaVim does not expose
/// output-driven titles, links, palette changes or OSC clipboard, so consume these
/// entire strings in a streaming filter, preserving every other VT sequence.
#[derive(Clone, Copy, Default)]
enum Strings {
    #[default]
    Text,
    Escape,
    Osc,
    OscEscape,
}

impl Strings {
    fn append(&mut self, input: &[u8], output: &mut Vec<u8>) {
        for &byte in input {
            *self = match (*self, byte) {
                (Self::Text, 0x1b) => Self::Escape,
                (Self::Text, _) => {
                    output.push(byte);
                    Self::Text
                }
                (Self::Escape, b']') => Self::Osc,
                (Self::Escape, 0x1b) => {
                    output.push(0x1b);
                    Self::Escape
                }
                (Self::Escape, _) => {
                    output.extend([0x1b, byte]);
                    Self::Text
                }
                (Self::Osc, 0x07 | 0x18 | 0x1a) => Self::Text,
                (Self::Osc, 0x1b) => Self::OscEscape,
                (Self::Osc, _) => Self::Osc,
                (Self::OscEscape, b'\\') => Self::Text,
                (Self::OscEscape, b']') => Self::Osc,
                (Self::OscEscape, 0x1b) => {
                    output.push(0x1b);
                    Self::Escape
                }
                (Self::OscEscape, _) => {
                    output.extend([0x1b, byte]);
                    Self::Text
                }
            };
        }
    }
}

#[cfg(test)]
mod tests;
