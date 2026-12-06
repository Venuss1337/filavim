//! Managed dependencies and bounded archive handling for the existing installer.
use super::*;
use sha2::{Digest, Sha256};

pub(super) fn json_url(url: &str, cancel: &AtomicBool) -> Result<Value> {
    ensure!(url.starts_with("https://"), "HTTPS source required");
    let temp = tempfile::NamedTempFile::new()?;
    download(url, temp.path(), cancel, 4 * 1024 * 1024)?;
    serde_json::from_reader(temp.reopen()?).context("Package source returned invalid JSON")
}

fn download(url: &str, dest: &Path, cancel: &AtomicBool, max: u64) -> Result<()> {
    download_progress(url, dest, cancel, max, &|_| {})
}

pub(super) enum DownloadSource {
    Trusted,
    #[cfg(test)]
    Loopback(String),
}

impl DownloadSource {
    fn validate(&self, address: &str) -> Result<()> {
        match self {
            Self::Trusted => trusted(address),
            #[cfg(test)]
            Self::Loopback(origin) => {
                let url = url::Url::parse(address)?;
                ensure!(
                    url.origin().ascii_serialization() == *origin
                        && url.host_str() == Some("127.0.0.1"),
                    "Fixture redirect escaped loopback origin"
                );
                Ok(())
            }
        }
    }

    fn protocol(&self) -> &'static str {
        match self {
            Self::Trusted => "=https",
            #[cfg(test)]
            Self::Loopback(_) => "=http",
        }
    }
}

pub(super) fn download_progress(
    url: &str,
    dest: &Path,
    cancel: &AtomicBool,
    max: u64,
    report: &impl Fn(&str),
) -> Result<()> {
    download_from(url, dest, cancel, max, report, DownloadSource::Trusted)
}

pub(super) fn download_from(
    url: &str,
    dest: &Path,
    cancel: &AtomicBool,
    max: u64,
    report: &impl Fn(&str),
    source: DownloadSource,
) -> Result<()> {
    let mut url = url.to_owned();

    for _ in 0..6 {
        source.validate(&url)?;
        let headers = tempfile::NamedTempFile::new()?;
        let mut c = Command::new(tool("curl")?);
        c.args([
            "-q", // Ignore user curl configuration before processing any options.
            "--fail",
            "--silent",
            "--show-error",
            "--proto",
            source.protocol(),
            "--connect-timeout",
            "15",
            "--max-time",
            "180",
            "--retry",
            "2",
            "--max-filesize",
            &max.to_string(),
            "--user-agent",
            "Filavim-LSP-Manager",
            "--dump-header",
        ])
        .arg(headers.path())
        .args(["--write-out", "%{http_code}", "--output"])
        .arg(dest)
        .arg(&url);
        let status = run_with_tick(c, cancel, 190, || {
            if let Ok(meta) = std::fs::metadata(dest) {
                let mut header_text = String::new();
                let total = headers
                    .reopen()
                    .ok()
                    .and_then(|file| file.take(65_537).read_to_string(&mut header_text).ok())
                    .filter(|size| *size <= 65_536)
                    .and_then(|_| {
                        header_text
                            .lines()
                            .filter_map(|line| line.split_once(':'))
                            .filter(|(key, _)| key.eq_ignore_ascii_case("content-length"))
                            .filter_map(|(_, v)| v.trim().parse::<u64>().ok())
                            .next_back()
                    });

                if let Some(total) = total {
                    report(&format!("Downloading: {} / {total} bytes", meta.len()));
                } else {
                    report(&format!("Downloading: {} bytes received", meta.len()));
                }
            }
        })?;

        ensure!(
            headers.as_file().metadata()?.len() <= 65536,
            "Response headers exceed limit"
        );

        if status.trim().starts_with('3') {
            let text = std::fs::read_to_string(headers.path())?;
            let location = text
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find(|(key, _)| key.eq_ignore_ascii_case("location"))
                .map(|(_, value)| value.trim())
                .context("Redirect has no location")?;
            url = url::Url::parse(&url)?.join(location)?.to_string();
            continue;
        }

        ensure!(
            status.trim() == "200",
            "Unexpected download response {status}"
        );
        ensure!(
            std::fs::metadata(dest)?.len() <= max,
            "Download exceeds size limit"
        );
        return Ok(());
    }

    bail!("Too many download redirects")
}

pub(super) fn trusted(url: &str) -> Result<()> {
    let url = url::Url::parse(url)?;
    ensure!(
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none(),
        "Trusted HTTPS URL required"
    );
    let path = url.path();
    ensure!(
        match url.host_str().unwrap_or("") {
            "registry.npmjs.org" => true,
            "nodejs.org" => path.starts_with("/dist/"),
            "api.github.com" =>
                path.starts_with("/repos/rust-lang/rust-analyzer/releases/")
                    || path.starts_with("/repos/clangd/clangd/releases/")
                    || path.starts_with("/repos/astral-sh/ruff/releases/")
                    || path.starts_with("/repos/LuaLS/lua-language-server/releases/")
                    || path.starts_with("/repos/tombi-toml/tombi/releases/"),
            "proxy.golang.org" => path == "/golang.org/x/tools/gopls/@latest",
            "github.com" =>
                path.starts_with("/rust-lang/rust-analyzer/releases/download/")
                    || path.starts_with("/clangd/clangd/releases/download/")
                    || path.starts_with("/LuaLS/lua-language-server/releases/download/")
                    || path.starts_with("/tombi-toml/tombi/releases/download/"),
            "release-assets.githubusercontent.com" => true,
            "pypi.org" => path.starts_with("/pypi/ruff/"),
            _ => false,
        },
        "Unexpected download host or path"
    );

    Ok(())
}

fn hash(path: &Path, cancel: &AtomicBool) -> Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut bytes = [0; 65536];

    loop {
        check(cancel)?;
        let n = file.read(&mut bytes)?;
        if n == 0 {
            break;
        }

        hash.update(&bytes[..n]);
    }

    Ok(format!("{:x}", hash.finalize()))
}

pub(super) fn verify(path: &Path, digest: &str, cancel: &AtomicBool) -> Result<()> {
    ensure!(
        digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "Publisher SHA-256 unavailable or malformed"
    );
    ensure!(
        hash(path, cancel)?.eq_ignore_ascii_case(digest),
        "Artifact checksum mismatch"
    );

    Ok(())
}

pub(super) fn copy_artifact(
    source: &mut impl Read,
    destination: &mut impl Write,
    limit: u64,
    cancel: &AtomicBool,
) -> Result<u64> {
    let mut buffer = [0; 65536];
    let mut total = 0;
    loop {
        check(cancel)?;
        let count = source.read(&mut buffer)?;
        if count == 0 {
            return Ok(total);
        }
        total += count as u64;
        ensure!(total <= limit, "Uncompressed artifact exceeds limit");
        destination.write_all(&buffer[..count])?;
    }
}

fn validate_archive_path(path: &Path) -> Result<()> {
    ensure!(
        path.components().all(|c| matches!(
            c,
            std::path::Component::Normal(_) | std::path::Component::CurDir
        )),
        "Archive path escapes installation"
    );
    ensure!(
        !path.to_string_lossy().contains(['\\', ':']),
        "Archive path contains platform escape syntax"
    );

    Ok(())
}

fn extract(archive: &Path, directory: &Path, zip: bool, cancel: &AtomicBool) -> Result<()> {
    const MAX_ENTRIES: usize = 30_000;
    const MAX_EXTRACTED_BYTES: u64 = 1024 * 1024 * 1024;
    const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;

    let mut total = 0u64;
    let mut count = 0;

    if zip {
        let mut archive = zip::ZipArchive::new(std::fs::File::open(archive)?)?;

        for index in 0..archive.len() {
            check(cancel)?;
            count += 1;
            ensure!(count <= MAX_ENTRIES, "Too many archive entries");
            let mut member = archive.by_index(index)?;
            let path = member.enclosed_name().context("Archive path traversal")?;
            validate_archive_path(&path)?;
            ensure!(
                member.unix_mode().is_none_or(|m| m & 0o170000 != 0o120000),
                "Archive symlink rejected"
            );
            let destination = directory.join(path);
            if member.is_dir() {
                std::fs::create_dir_all(destination)?;
                continue;
            }

            total = total
                .checked_add(member.size())
                .context("Archive size overflow")?;
            ensure!(
                total <= MAX_EXTRACTED_BYTES && member.size() <= MAX_FILE_BYTES,
                "Archive extraction limit exceeded"
            );
            std::fs::create_dir_all(destination.parent().unwrap())?;
            let size = member.size();
            let copied = copy_artifact(
                &mut member,
                &mut std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(destination)?,
                size,
                cancel,
            )?;
            ensure!(copied == size, "Incomplete ZIP member");
        }
    } else {
        let decoder = flate2::read::GzDecoder::new(std::fs::File::open(archive)?);
        let mut archive = tar::Archive::new(decoder);

        for entry in archive.entries()? {
            check(cancel)?;
            let mut entry = entry?;
            count += 1;
            ensure!(count <= MAX_ENTRIES, "Too many archive entries");
            let path = entry.path()?.into_owned();
            validate_archive_path(&path)?;
            let kind = entry.header().entry_type();
            // Official Node archives contain npm convenience symlinks. Explicit
            // node/npm-cli launches need none of them; never materialize links.
            if kind.is_symlink() || kind.is_hard_link() {
                continue;
            }

            let destination = directory.join(path);
            if kind.is_dir() {
                std::fs::create_dir_all(destination)?;
                continue;
            }

            ensure!(kind.is_file(), "Special archive entry rejected");
            total = total
                .checked_add(entry.size())
                .context("Archive size overflow")?;
            ensure!(
                total <= MAX_EXTRACTED_BYTES && entry.size() <= MAX_FILE_BYTES,
                "Archive extraction limit exceeded"
            );
            std::fs::create_dir_all(destination.parent().unwrap())?;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&destination)?;
            let size = entry.size();
            let copied = copy_artifact(&mut entry, &mut file, size, cancel)?;
            ensure!(copied == size, "Incomplete tar member");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(std::fs::Permissions::from_mode(
                    entry.header().mode()? & 0o755,
                ))?;
            }
        }
    }

    Ok(())
}

pub(super) fn find_executable(root: &Path, name: &str) -> Result<PathBuf> {
    let mut pending = vec![root.to_path_buf()];
    let mut files = 0;

    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(directory)? {
            let entry = entry?;
            files += 1;
            ensure!(files <= 30000, "Installation layout exceeds limit");
            let kind = entry.file_type()?;
            ensure!(!kind.is_symlink(), "Installation contains a symlink");

            if kind.is_dir() {
                pending.push(entry.path());
            } else if entry.file_name() == name {
                return Ok(entry.path());
            }
        }
    }

    bail!("Expected executable {name} absent from installation")
}

pub(super) fn install_rust_analyzer(
    release: &Value,
    staging: &Path,
    cancel: &AtomicBool,
    report: &impl Fn(&str),
) -> Result<()> {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        _ => bail!("rust-analyzer downloads support x86_64/aarch64 only"),
    };
    let target = match std::env::consts::OS {
        "windows" => "pc-windows-msvc.zip",
        "macos" => "apple-darwin.gz",
        "linux" => "unknown-linux-gnu.gz",
        _ => bail!("Unsupported rust-analyzer platform"),
    };
    let name = format!("rust-analyzer-{arch}-{target}");
    let asset = release["assets"]
        .as_array()
        .and_then(|a| a.iter().find(|v| v["name"] == name))
        .context("Release has no executable for this OS/architecture")?;
    let url = asset["browser_download_url"]
        .as_str()
        .context("Missing download URL")?;
    ensure!(
        url.starts_with("https://github.com/rust-lang/rust-analyzer/releases/download/"),
        "Unexpected release download host/path"
    );
    let digest = asset["digest"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .context("No publisher asset SHA-256 available; refusing unverified executable")?;
    ensure!(
        digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid SHA-256 digest"
    );
    let archive = staging.join("download");
    report("Downloading official executable and verifying SHA-256");
    download_progress(url, &archive, cancel, 128 * 1024 * 1024, report)?;
    verify(&archive, digest, cancel)?;
    let output = staging.join(if cfg!(windows) {
        "rust-analyzer.exe"
    } else {
        "rust-analyzer"
    });

    if cfg!(windows) {
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&archive)?)?;
        let mut member = zip.by_name("rust-analyzer.exe")?;
        ensure!(
            member.size() <= 256 * 1024 * 1024,
            "Uncompressed executable exceeds limit"
        );
        let size = member.size();
        let copied = copy_artifact(
            &mut member,
            &mut std::fs::File::create(&output)?,
            size,
            cancel,
        )?;
        ensure!(copied == size, "Incomplete rust-analyzer archive member");
    } else {
        let mut gzip = flate2::read::GzDecoder::new(std::fs::File::open(&archive)?);
        copy_artifact(
            &mut gzip,
            &mut std::fs::File::create(&output)?,
            256 * 1024 * 1024,
            cancel,
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&output, std::fs::Permissions::from_mode(0o700))?;
        }
    }

    std::fs::remove_file(archive)?;

    Ok(())
}

pub(super) fn native_executable(entry: &Entry) -> String {
    if cfg!(windows) {
        format!("{}.exe", entry.executable)
    } else {
        entry.executable.into()
    }
}

fn release_archive_name(entry: &Entry, version: &str, os: &str, arch: &str) -> Result<String> {
    let name = match entry.method {
        Method::GithubClang => {
            let platform = if os == "macos" { "mac" } else { os };
            format!("clangd-{platform}-{version}.zip")
        }
        Method::GithubLua => {
            let platform = match os {
                "windows" => "win32",
                "macos" => "darwin",
                _ => os,
            };
            let arch = if arch == "aarch64" { "arm64" } else { "x64" };
            let extension = if os == "windows" { "zip" } else { "tar.gz" };
            format!("lua-language-server-{version}-{platform}-{arch}.{extension}")
        }
        Method::GithubTombi => {
            let (target, extension) = match os {
                "windows" => ("pc-windows-msvc", "zip"),
                "macos" => ("apple-darwin", "tar.gz"),
                _ => ("unknown-linux-musl", "tar.gz"),
            };
            let version = version.trim_start_matches('v');
            format!("tombi-cli-{version}-{arch}-{target}.{extension}")
        }
        _ => bail!("Unsupported release archive"),
    };
    Ok(name)
}

pub(super) fn install_archive(
    entry: &Entry,
    release: &Value,
    directory: &Path,
    cancel: &AtomicBool,
    report: &impl Fn(&str),
) -> Result<()> {
    let version = release["tag_name"]
        .as_str()
        .context("Missing release version")?;
    let name = release_archive_name(entry, version, std::env::consts::OS, std::env::consts::ARCH)?;
    let asset = release["assets"]
        .as_array()
        .and_then(|assets| assets.iter().find(|asset| asset["name"] == name))
        .with_context(|| format!("Release does not contain {name}"))?;
    let url = asset["browser_download_url"]
        .as_str()
        .context("Missing release asset URL")?;
    let digest = asset["digest"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .context("No published release asset SHA-256")?;
    let archive = directory.join("download");
    report(&format!("Downloading {} {version}", entry.id));
    download_progress(url, &archive, cancel, 256 * 1024 * 1024, report)?;
    verify(&archive, digest, cancel)?;
    extract(&archive, directory, name.ends_with(".zip"), cancel)?;
    std::fs::remove_file(archive)?;

    let executable = find_executable(directory, &native_executable(entry))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700))?;
    }
    let _ = executable;
    Ok(())
}

pub(super) fn go_toolchain() -> Result<PathBuf> {
    tool("go").context("Install or update Go and put its bin directory on PATH for gopls")
}

pub(super) fn install_gopls(
    go: &Path,
    version: &str,
    directory: &Path,
    cancel: &AtomicBool,
    report: &impl Fn(&str),
) -> Result<()> {
    let build = tempfile::tempdir()?;
    let mut command = Command::new(go);
    // Keep the build independent of the current project and Go's user configuration.
    command
        .current_dir(build.path())
        .env("GOBIN", directory)
        .env("GOPATH", build.path())
        .env("GOCACHE", build.path().join("cache"))
        .env("GOMODCACHE", build.path().join("modules"))
        .env("GOENV", "off")
        .env("GOWORK", "off")
        .env("GOTOOLCHAIN", "local")
        .env("GOFLAGS", "")
        .env("GOOS", std::env::consts::OS.replace("macos", "darwin"))
        .env(
            "GOARCH",
            if cfg!(target_arch = "aarch64") {
                "arm64"
            } else {
                "amd64"
            },
        )
        .env("CGO_ENABLED", "0")
        .env("GOPROXY", "https://proxy.golang.org")
        .env("GOSUMDB", "sum.golang.org")
        .env("GOPRIVATE", "")
        .env("GOINSECURE", "")
        .env("GONOPROXY", "none")
        .env("GONOSUMDB", "none")
        .args(["install", &format!("golang.org/x/tools/gopls@{version}")]);
    let started = Instant::now();
    run_with_tick(command, cancel, 600, || {
        report(&format!("Building verified gopls {version} ({} s elapsed)", started.elapsed().as_secs()))
    })
    .context("Could not build gopls. Check the installed Go version and access to proxy.golang.org and sum.golang.org")?;
    Ok(())
}

fn existing_node(data: &Path, store: &Store, cancel: &AtomicBool) -> Result<PathBuf> {
    if let Ok((node, _)) = npm()
        && compatible(&node, cancel)
    {
        return Ok(node);
    }

    let parent = data.join("runtimes/node").canonicalize()?;
    let node = store
        .managed_node
        .as_ref()
        .context("No managed Node runtime")?
        .canonicalize()?;
    let relative = node
        .strip_prefix(&parent)
        .context("Managed Node is outside its runtime directory")?;
    ensure!(
        relative.components().next().is_some_and(|part| part
            .as_os_str()
            .to_string_lossy()
            .starts_with("generation-")),
        "Invalid managed Node generation"
    );
    ensure!(
        compatible(&node, cancel),
        "Managed Node runtime is missing or incompatible"
    );

    Ok(node)
}

fn compatible(node: &Path, cancel: &AtomicBool) -> bool {
    node_version(node, cancel).is_ok_and(|s| {
        let components: Vec<_> = s
            .trim()
            .trim_start_matches('v')
            .split('.')
            .map(str::parse::<u32>)
            .collect::<Result<_, _>>()
            .unwrap_or_default();
        matches!(components.as_slice(), [major, minor, patch] if (*major, *minor, *patch) >= (22, 22, 2))
    })
}

fn node_version(node: &Path, cancel: &AtomicBool) -> Result<String> {
    let mut probe = command(node, &["--version".into()]);
    probe.env_remove("NODE_OPTIONS").env_remove("NODE_PATH");
    run(probe, cancel, 5)
}

fn npm_cli(node: &Path) -> Result<PathBuf> {
    let parent = node.parent().context("Node has no parent")?;
    [
        parent.join("node_modules/npm/bin/npm-cli.js"),
        parent.join("../lib/node_modules/npm/bin/npm-cli.js"),
        parent.join("../share/nodejs/npm/bin/npm-cli.js"),
    ]
    .into_iter()
    .find(|p| p.is_file())
    .context("Node distribution has no npm CLI")
}

pub(super) fn node(
    data: &Path,
    store: &Store,
    cancel: &AtomicBool,
    report: &impl Fn(&str),
) -> Result<NodeRuntime> {
    if let Ok(node) = existing_node(data, store, cancel)
        && let Ok(cli) = npm_cli(&node)
    {
        return Ok(NodeRuntime {
            node,
            cli,
            staging: None,
        });
    }

    check(cancel)?;
    download_node(data, cancel, report)
}

pub(super) struct NodeRuntime {
    pub node: PathBuf,
    pub cli: PathBuf,
    pub staging: Option<tempfile::TempDir>,
}

pub(super) fn download_node(
    data: &Path,
    cancel: &AtomicBool,
    report: &impl Fn(&str),
) -> Result<NodeRuntime> {
    report("Resolving managed Node 24 LTS runtime");
    let releases = json_url("https://nodejs.org/dist/index.json", cancel)?;
    let release = releases
        .as_array()
        .and_then(|v| {
            v.iter().find(|r| {
                r["version"]
                    .as_str()
                    .is_some_and(|v| v.starts_with("v24.") && !v.contains('-'))
                    && r["lts"].as_str().is_some()
            })
        })
        .context("No stable Node 24 LTS release")?;
    let version = release["version"].as_str().unwrap();
    ensure!(
        version
            .chars()
            .all(|c| c.is_ascii_digit() || ".v".contains(c)),
        "Invalid Node version"
    );
    let platform = match std::env::consts::OS {
        "windows" => "win",
        "macos" => "darwin",
        "linux" => "linux",
        _ => bail!("Unsupported Node platform"),
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        _ => bail!("Unsupported Node architecture"),
    };
    let zip = cfg!(windows);
    let filename = format!(
        "node-{version}-{platform}-{arch}.{}",
        if zip { "zip" } else { "tar.gz" }
    );

    let base = format!("https://nodejs.org/dist/{version}");
    let checksums = tempfile::NamedTempFile::new()?;
    download(
        &format!("{base}/SHASUMS256.txt"),
        checksums.path(),
        cancel,
        1024 * 1024,
    )?;
    let hashes = std::fs::read_to_string(checksums.path())?;
    let digest = hashes
        .lines()
        .find_map(|line| {
            let mut p = line.split_whitespace();
            let hash = p.next()?;
            (p.next()? == filename).then_some(hash)
        })
        .context("Node artifact missing from official checksum manifest")?;
    let parent = data.join("runtimes/node");
    std::fs::create_dir_all(&parent)?;
    let staging = tempfile::Builder::new()
        .prefix("generation-")
        .tempdir_in(&parent)?;
    std::fs::write(staging.path().join(".filavim-owned"), "node")?;
    let archive = staging.path().join("download");
    download_progress(
        &format!("{base}/{filename}"),
        &archive,
        cancel,
        128 * 1024 * 1024,
        report,
    )?;
    verify(&archive, digest, cancel)?;
    extract(&archive, staging.path(), zip, cancel)?;
    std::fs::remove_file(archive)?;
    let node =
        find_executable(staging.path(), if zip { "node.exe" } else { "node" })?.canonicalize()?;

    ensure!(
        node_version(&node, cancel)?.trim() == version,
        "Downloaded Node did not report the expected runtime version {version}"
    );
    let cli = npm_cli(&node)?;
    Ok(NodeRuntime {
        node,
        cli,
        staging: Some(staging),
    })
}

pub(super) fn isolate_npm(command: &mut Command, directory: &Path) -> Result<()> {
    let config = directory.join("isolated.npmrc");
    std::fs::write(
        &config,
        "ignore-scripts=true\naudit=false\nfund=false\nregistry=https://registry.npmjs.org\n",
    )?;
    let global = directory.join("global.npmrc");
    std::fs::write(&global, "")?;

    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("NPM_CONFIG_")
        {
            command.env_remove(name);
        }
    }

    command
        .env_remove("NODE_OPTIONS")
        .env("NPM_CONFIG_USERCONFIG", &config)
        .env("NPM_CONFIG_GLOBALCONFIG", &global)
        .env("NPM_CONFIG_IGNORE_SCRIPTS", "true");

    Ok(())
}

pub(super) fn validate_lock(directory: &Path) -> Result<()> {
    let lock: Value = serde_json::from_slice(&std::fs::read(directory.join("package-lock.json"))?)?;
    let packages = lock["packages"]
        .as_object()
        .context("npm returned no package lock")?;
    ensure!(packages.len() <= 3000, "Too many package dependencies");

    for (name, package) in packages {
        if name.is_empty() {
            continue;
        }

        let url = url::Url::parse(
            package["resolved"]
                .as_str()
                .context("Dependency has no registry artifact")?,
        )?;
        ensure!(
            url.scheme() == "https"
                && url.host_str() == Some("registry.npmjs.org")
                && url.username().is_empty(),
            "Dependency URL outside trusted npm registry"
        );
        ensure!(
            package["integrity"]
                .as_str()
                .is_some_and(|s| s.starts_with("sha512-")),
            "Dependency has no SHA-512 integrity"
        );
        ensure!(
            !package["link"].as_bool().unwrap_or(false),
            "Linked npm dependencies are not managed artifacts"
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn source_policy_rejects_unapproved_origins_and_paths() {
        for url in [
            "http://registry.npmjs.org/pyright",
            "https://registry.npmjs.org.evil.test/pkg",
            "https://user@registry.npmjs.org/pkg",
            "https://nodejs.org/other/node.zip",
            "https://github.com/attacker/tool/releases/download/x/tool.exe",
            "https://registry.npmjs.org:444/pkg",
        ] {
            assert!(trusted(url).is_err(), "{url}");
        }

        for entry in crate::lsp_catalog::CATALOG {
            assert!(trusted(entry.update_source).is_ok(), "{}", entry.id);
        }
    }

    #[test]
    fn checksums_are_verified_against_actual_bytes() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let cancel = AtomicBool::new(false);
        std::fs::write(file.path(), b"abc").unwrap();
        verify(
            file.path(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            &cancel,
        )
        .unwrap();
        std::fs::write(file.path(), b"abd").unwrap();
        assert!(
            verify(
                file.path(),
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                &cancel
            )
            .is_err()
        );
        assert!(verify(file.path(), "unknown", &cancel).is_err());
    }

    #[test]
    fn artifact_copy_checks_actual_size_and_cancellation_during_reads() {
        let cancel = AtomicBool::new(false);
        let mut output = Vec::new();
        let error = copy_artifact(&mut &b"too long"[..], &mut output, 3, &cancel).unwrap_err();
        assert!(error.to_string().contains("exceeds limit"));
        assert!(output.is_empty());

        struct InterruptAfterChunk<'a>(&'a AtomicBool);
        impl Read for InterruptAfterChunk<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
                assert!(
                    !self.0.swap(true, Ordering::AcqRel),
                    "read continued after cancellation"
                );
                buffer[0] = b'x';
                Ok(1)
            }
        }

        let error =
            copy_artifact(&mut InterruptAfterChunk(&cancel), &mut output, 3, &cancel).unwrap_err();
        assert!(error.to_string().contains("cancelled"));
        assert_eq!(output, b"x");
    }

    fn archive(name: &str, content: &[u8]) -> tempfile::NamedTempFile {
        use std::io::Write;
        let mut file = tempfile::NamedTempFile::new().unwrap();
        let mut writer = zip::ZipWriter::new(file.as_file_mut());
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(content).unwrap();
        writer.finish().unwrap();
        file
    }

    #[test]
    fn archive_extraction_rejects_escape_duplicate_and_cancelled_writes() {
        let directory = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);

        for path in ["../escape", "C:/escape", "folder\\escape"] {
            let archive = archive(path, b"untrusted");
            assert!(
                extract(archive.path(), directory.path(), true, &cancel).is_err(),
                "{path}"
            );
        }

        let archive = archive("bin/server", b"verified");
        extract(archive.path(), directory.path(), true, &cancel).unwrap();
        assert_eq!(
            std::fs::read(directory.path().join("bin/server")).unwrap(),
            b"verified"
        );
        assert!(extract(archive.path(), directory.path(), true, &cancel).is_err());
        assert!(
            extract(
                archive.path(),
                directory.path(),
                true,
                &AtomicBool::new(true)
            )
            .is_err()
        );
        let malformed = tempfile::NamedTempFile::new().unwrap();
        assert!(extract(malformed.path(), directory.path(), true, &cancel).is_err());
    }

    #[test]
    fn npm_lock_rejects_untrusted_dependencies_before_installation() {
        let directory = tempfile::tempdir().unwrap();
        let mut lock = json!({"packages":{"":{},"node_modules/server":{"resolved":"https://registry.npmjs.org/server/-/server-1.0.tgz","integrity":"sha512-ZmFrZQ=="}}});
        let write = |lock: &Value| {
            std::fs::write(
                directory.path().join("package-lock.json"),
                serde_json::to_vec(lock).unwrap(),
            )
            .unwrap()
        };
        write(&lock);
        validate_lock(directory.path()).unwrap();
        lock["packages"]["node_modules/server"]["resolved"] =
            json!("https://example.com/server.tgz");
        write(&lock);
        assert!(validate_lock(directory.path()).is_err());
        lock["packages"]["node_modules/server"]["resolved"] =
            json!("https://registry.npmjs.org/server.tgz");
        lock["packages"]["node_modules/server"]["integrity"] = Value::Null;
        write(&lock);
        assert!(validate_lock(directory.path()).is_err());
    }

    #[test]
    fn isolated_npm_configuration_uses_distinct_user_and_global_files() {
        let directory = tempfile::tempdir().unwrap();
        let mut command = Command::new("node");
        isolate_npm(&mut command, directory.path()).unwrap();
        let env: BTreeMap<_, _> = command
            .get_envs()
            .filter_map(|(key, value)| {
                value.map(|v| (key.to_string_lossy().into_owned(), v.to_owned()))
            })
            .collect();
        assert_ne!(env["NPM_CONFIG_USERCONFIG"], env["NPM_CONFIG_GLOBALCONFIG"]);
        assert!(Path::new(&env["NPM_CONFIG_USERCONFIG"]).is_file());
        assert!(Path::new(&env["NPM_CONFIG_GLOBALCONFIG"]).is_file());
    }
}
