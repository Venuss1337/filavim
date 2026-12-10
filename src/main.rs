#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

fn main() -> anyhow::Result<()> {
    #[cfg(feature = "perf")]
    filavim::perf::application_entry();

    let mut args = std::env::args_os().skip(1).peekable();
    let smoke_mode = args.peek().and_then(|argument| argument.to_str());

    if matches!(smoke_mode, Some("--smoke-test" | "--lsp-smoke-test")) {
        let run_lsp_smoke = smoke_mode == Some("--lsp-smoke-test");
        args.next();
        let report = args
            .next()
            .ok_or_else(|| anyhow::anyhow!("--smoke-test REPORT FILE"))?;
        let path = args
            .next()
            .ok_or_else(|| anyhow::anyhow!("--smoke-test REPORT FILE"))?;
        return if run_lsp_smoke {
            filavim::gui::smoke_lsp(path.into(), report.into())
        } else {
            filavim::gui::smoke(path.into(), report.into())
        };
    }

    let mut path = None;
    let mut options_finished = false;

    for arg in args {
        if !options_finished && arg == "--" {
            options_finished = true;
            continue;
        }

        if !options_finished && (arg == "--version" || arg == "-V") {
            println!("filavim-gpui 0.4.0");
            return Ok(());
        }

        if !options_finished && (arg == "--help" || arg == "-h") {
            println!(
                "Filavim GPUI\nUsage: filavim [FILE|DIRECTORY]\nCtrl-O opens a file. Ctrl-S saves. :e/:w/:q use existing commands."
            );
            return Ok(());
        }

        if !options_finished && arg.to_string_lossy().starts_with('-') {
            anyhow::bail!("Unknown option: {}", arg.to_string_lossy());
        }
        if path.replace(std::path::PathBuf::from(arg)).is_some() {
            anyhow::bail!(
                "Supply one initial file or project; open additional files from the editor"
            );
        }
    }

    filavim::gui::run(path, filavim::config::Config::load()?)
}
