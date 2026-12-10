use super::*;
use std::time::{Duration, Instant};

#[test]
fn strips_complete_osc_strings_even_when_split_across_reads() {
    let mut filter = Strings::default();
    let mut output = Vec::new();
    for piece in [
        b"before\x1b".as_slice(),
        b"]52;c;secret\x1b",
        b"\\after\x1b[31mred",
        b"\x1b]title\x07end",
    ] {
        filter.append(piece, &mut output);
    }
    assert_eq!(output, b"beforeafter\x1b[31mredend");
}

#[test]
fn terminal_grid_handles_alternate_screen_styles_and_bounded_scrollback() {
    let size = Size::new(30, 5, 9, 20);
    let (input, _receive) = async_channel::bounded(1);
    let replies = Replies {
        input,
        size: Arc::new(Mutex::new(size)),
    };
    let mut term = Term::new(
        term::Config {
            scrolling_history: 3,
            osc52: Osc52::Disabled,
            ..Default::default()
        },
        &size,
        replies,
    );
    let mut parser: Processor<StdSyncHandler> = Processor::new();

    parser.advance(&mut term, b"\x1b[31mred\x1b[0m\r\x1b[?1049halt");
    assert!(term.mode().contains(TermMode::ALT_SCREEN));
    parser.advance(&mut term, b"\x1b[?1049l");
    let first = &term.grid()[Line(0)][Column(0)];
    assert_eq!(first.c, 'r');
    assert_eq!(
        first.fg,
        Color::Named(alacritty_terminal::vte::ansi::NamedColor::Red)
    );

    parser.advance(&mut term, "界".as_bytes());
    assert!(
        term.grid()[Line(0)][Column(0)]
            .flags
            .contains(Flags::WIDE_CHAR)
    );
    for _ in 0..15 {
        parser.advance(&mut term, b"\r\none");
    }
    assert_eq!(term.grid().history_size(), 3);
}

#[test]
fn real_shell_accepts_input_resizes_and_releases_the_pty() {
    let work = tempfile::tempdir().unwrap();
    let directory = work.path().join("Café working directory");
    std::fs::create_dir(&directory).unwrap();
    std::fs::write(directory.join("relative.txt"), "FILAVIM_CWD_OK\n").unwrap();
    // Windows canonicalization deliberately supplies a verbatim drive path.
    let directory = std::fs::canonicalize(directory).unwrap();
    let size = Size::new(100, 24, 9, 20);
    let request = ShellRequest {
        choice: if cfg!(windows) { "cmd" } else { "configured" }.into(),
        directory,
        config: if cfg!(windows) {
            Default::default()
        } else {
            crate::config::TerminalConfig {
                shell: Some(PathBuf::from("/bin/sh")),
                ..Default::default()
            }
        },
    };

    let (session, wake) = Session::open(request, size).unwrap();
    // An echo of the literal keystrokes does not contain the expanded marker.
    let command = if cfg!(windows) {
        b"set LAVIM=PTY_OK\recho FILA%LAVIM%\rtype relative.txt\r".to_vec()
    } else {
        b"printf 'FILA%s\\n' 'PTY_OK'\rcat relative.txt\r".to_vec()
    };

    session.write(command).unwrap();
    wait_for(|| {
        while wake.try_recv().is_ok() {}
        if let Status::Failed(error) = session.status() {
            panic!("real shell failed: {error}");
        }
        session.frame().is_some_and(|frame| {
            let text: String = frame.cells.iter().map(|cell| cell.symbol).collect();
            text.contains("FILAPTY_OK") && text.contains("FILAVIM_CWD_OK")
        })
    });

    let resized = Size::new(72, 12, 8, 18);
    session.resize(resized);
    wait_for(|| session.frame().is_some_and(|frame| frame.size == resized));
    let closed = session.close();
    wait_for(|| closed.is_closed());
    assert!(!session.status().live());
}

#[test]
fn combining_retention_is_bounded_even_across_chunks_and_cursor_motion() {
    let size = Size::default();
    let (input, _receive) = async_channel::bounded(1);
    let replies = Replies {
        input,
        size: Arc::new(Mutex::new(size)),
    };
    let mut term = Term::new(term::Config::default(), &size, replies);
    let mut parser = Output::default();

    parser.feed(b"q", &mut term);
    for _ in 0..MAX_COMBINING * 4 {
        parser.feed(b"\x1b[2G\xcc", &mut term);
        parser.feed(b"\x81", &mut term);
    }
    let cell = &term.grid()[Line(0)][Column(0)];
    assert_eq!(cell.c, 'q');
    assert_eq!(cell.zerowidth().unwrap().len(), MAX_COMBINING);
}

fn wait_for(mut condition: impl FnMut() -> bool) {
    let limit = Instant::now() + Duration::from_secs(8);
    while !condition() {
        assert!(
            Instant::now() < limit,
            "timed out waiting for the terminal operation"
        );
        thread::sleep(Duration::from_millis(5));
    }
}
