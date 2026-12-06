//! Curated executable software sources, not an executable external registry.
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    GithubRust,
    GithubClang,
    GithubLua,
    GithubTombi,
    GoModule,
    Npm(&'static str),
    Python(&'static str),
}

#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub id: &'static str,
    pub name: &'static str,
    pub languages: &'static [&'static str],
    pub extensions: &'static [&'static str],
    pub roots: &'static [&'static str],
    pub platforms: &'static [&'static str],
    pub architectures: &'static [&'static str],
    pub update_source: &'static str,
    pub source: &'static str,
    pub method: Method,
    pub executable: &'static str,
    pub version_executable: &'static str,
    pub args: &'static [&'static str],
    pub recommended: bool,
    pub complementary: bool,
    pub runtime: &'static str,
    pub notes: &'static str,
}

const TS: &[&str] = &[
    "typescript",
    "javascript",
    "typescriptreact",
    "javascriptreact",
];
const TS_ROOTS: &[&str] = &["tsconfig.json", "jsconfig.json", "package.json", ".git"];
const DESKTOP_PLATFORMS: &[&str] = &["windows", "macos", "linux"];
const DESKTOP_ARCHITECTURES: &[&str] = &["x86_64", "aarch64"];
const ESLINT_CONFIGS: &[&str] = &[
    "eslint.config.js",
    "eslint.config.mjs",
    "eslint.config.cjs",
    "eslint.config.ts",
    "eslint.config.mts",
    "eslint.config.cts",
    ".eslintrc",
    ".eslintrc.js",
    ".eslintrc.cjs",
    ".eslintrc.json",
    ".eslintrc.yaml",
    ".eslintrc.yml",
];
const TAILWIND_CONFIGS: &[&str] = &[
    "tailwind.config.js",
    "tailwind.config.cjs",
    "tailwind.config.mjs",
    "tailwind.config.ts",
    "tailwind.config.cts",
    "tailwind.config.mts",
];

pub const CATALOG: &[Entry] = &[
    Entry {
        id: "rust-analyzer",
        name: "Rust · rust-analyzer",
        languages: &["rust"],
        extensions: &["rs"],
        roots: &["Cargo.toml", "rust-project.json", ".git"],
        platforms: &["windows", "macos", "linux"],
        architectures: &["x86_64", "aarch64"],
        update_source: "https://api.github.com/repos/rust-lang/rust-analyzer/releases/latest",
        source: "https://github.com/rust-lang/rust-analyzer",
        method: Method::GithubRust,
        executable: "rust-analyzer",
        version_executable: "rust-analyzer",
        args: &[],
        recommended: true,
        complementary: false,
        runtime: "Rust toolchain / Cargo and rust-src for standard-library analysis; curl for installation",
        notes: "Official release executable, SHA-256 verified against GitHub's asset digest. Windows/macOS/Linux x86_64 and aarch64; Linux GNU. No automatic rustup changes.",
    },
    Entry {
        id: "vtsls",
        name: "TypeScript / JavaScript · vtsls",
        languages: TS,
        extensions: &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"],
        roots: TS_ROOTS,
        platforms: &["windows", "macos", "linux"],
        architectures: &["x86_64", "aarch64"],
        update_source: "https://registry.npmjs.org/@vtsls%2flanguage-server/latest",
        source: "https://github.com/yioneko/vtsls",
        method: Method::Npm("@vtsls/language-server"),
        executable: "vtsls",
        version_executable: "vtsls",
        args: &["--stdio"],
        recommended: false,
        complementary: false,
        runtime: "Node.js >= 20 and npm; supported maintained Node LTS recommended",
        notes: "Compatibility-first default: wraps VS Code's TypeScript service. Uses its bundled SDK by default; existing TypeScript 6/plugin projects can keep their SDK. Not an objective performance ranking.",
    },
    Entry {
        id: "typescript-native",
        name: "TypeScript / JavaScript · TypeScript 7 native",
        languages: TS,
        extensions: &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"],
        roots: TS_ROOTS,
        platforms: &["windows", "macos", "linux"],
        architectures: &["x86_64", "aarch64"],
        update_source: "https://registry.npmjs.org/typescript/latest",
        source: "https://www.typescriptlang.org/download/",
        method: Method::Npm("typescript"),
        executable: "tsc",
        version_executable: "tsc",
        args: &["--lsp", "--stdio"],
        recommended: false,
        complementary: false,
        runtime: "Node.js >= 20 and npm to install/launch the stable platform package",
        notes: "Performance alternative: stable typescript >= 7, never native-preview. Native LSP does not replace the TypeScript 6 programmatic API required by some Vue/Angular/plugins. Selecting this replaces vtsls for this scope.",
    },
    Entry {
        id: "basedpyright",
        name: "Python · basedpyright",
        languages: &["python"],
        extensions: &["py", "pyi"],
        roots: &[
            "pyrightconfig.json",
            "pyproject.toml",
            "setup.cfg",
            "setup.py",
            ".git",
        ],
        platforms: &["windows", "macos", "linux"],
        architectures: &["x86_64", "aarch64"],
        update_source: "https://registry.npmjs.org/basedpyright/latest",
        source: "https://docs.basedpyright.com/latest/installation/command-line-and-language-server/",
        method: Method::Npm("basedpyright"),
        executable: "basedpyright-langserver",
        version_executable: "basedpyright",
        args: &["--stdio"],
        recommended: false,
        complementary: false,
        runtime: "Node.js >= 20 and npm; project Python interpreter for environment-specific imports",
        notes: "Type analysis, completion and navigation. Official npm distribution in an isolated prefix. Ruff supplies complementary lint diagnostics, formatting and quick fixes.",
    },
    Entry {
        id: "ruff",
        name: "Python · Ruff",
        languages: &["python"],
        extensions: &["py", "pyi"],
        roots: &["pyproject.toml", "ruff.toml", ".ruff.toml", ".git"],
        platforms: &["windows", "macos", "linux"],
        architectures: &["x86_64", "aarch64"],
        update_source: "https://api.github.com/repos/astral-sh/ruff/releases/latest",
        source: "https://docs.astral.sh/ruff/installation/",
        method: Method::Python("ruff"),
        executable: "ruff",
        version_executable: "ruff",
        args: &["server"],
        recommended: true,
        complementary: true,
        runtime: "Python >= 3.8 with venv and pip for installation; Ruff's executable is native",
        notes: "Lint diagnostics, code actions and formatting alongside basedpyright. Binary wheels only: no source-build scripts. Does not replace the Python type-analysis server.",
    },
    Entry {
        id: "clangd",
        name: "C / C++ · clangd",
        languages: &["c", "cpp"],
        extensions: &["c", "h", "cc", "cpp", "cxx", "hpp", "hh"],
        roots: &[
            "compile_commands.json",
            "compile_flags.txt",
            "CMakeLists.txt",
            ".git",
        ],
        platforms: &["windows", "macos", "linux"],
        architectures: &["x86_64"],
        update_source: "https://api.github.com/repos/clangd/clangd/releases/latest",
        source: "https://github.com/clangd/clangd",
        method: Method::GithubClang,
        executable: "clangd",
        version_executable: "clangd",
        args: &[],
        recommended: true,
        complementary: false,
        runtime: "Native executable; compilation database recommended",
        notes: "Official ZIP release with published asset SHA-256. Missing compile_commands.json limits project-specific semantic results.",
    },
    Entry {
        id: "typescript-language-server",
        name: "TypeScript / JavaScript · TypeScript Language Server",
        languages: TS,
        extensions: &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"],
        roots: TS_ROOTS,
        platforms: &["windows", "macos", "linux"],
        architectures: &["x86_64", "aarch64"],
        update_source: "https://registry.npmjs.org/typescript-language-server/latest",
        source: "https://github.com/typescript-language-server/typescript-language-server",
        method: Method::Npm("typescript-language-server"),
        executable: "typescript-language-server",
        version_executable: "typescript-language-server",
        args: &["--stdio"],
        recommended: true,
        complementary: false,
        runtime: "Managed Node LTS and isolated npm; project TypeScript preferred",
        notes: "A managed TypeScript 6 fallback is provided; project-local tsserver remains preferred.",
    },
    Entry {
        id: "pyright",
        name: "Python · Pyright",
        languages: &["python"],
        extensions: &["py", "pyi", "pyw"],
        roots: &["pyrightconfig.json", "pyproject.toml", "setup.cfg", ".git"],
        platforms: &["windows", "macos", "linux"],
        architectures: &["x86_64", "aarch64"],
        update_source: "https://registry.npmjs.org/pyright/latest",
        source: "https://github.com/microsoft/pyright",
        method: Method::Npm("pyright"),
        executable: "pyright-langserver",
        version_executable: "pyright",
        args: &["--stdio"],
        recommended: true,
        complementary: false,
        runtime: "Managed Node LTS; project Python for environment-specific imports",
        notes: "Type analysis without installing Python globally. Select a project interpreter for third-party imports.",
    },
    Entry {
        id: "json-language-server",
        name: "JSON / JSONC · JSON Language Server",
        languages: &["json", "jsonc"],
        extensions: &["json", "jsonc"],
        roots: &["package.json", ".git"],
        platforms: &["windows", "macos", "linux"],
        architectures: &["x86_64", "aarch64"],
        update_source: "https://registry.npmjs.org/vscode-json-languageserver/latest",
        source: "https://github.com/microsoft/vscode/tree/main/extensions/json-language-features/server",
        method: Method::Npm("vscode-json-languageserver"),
        executable: "vscode-json-languageserver",
        version_executable: "vscode-json-languageserver",
        args: &["--stdio"],
        recommended: true,
        complementary: false,
        runtime: "Managed Node LTS",
        notes: "Published vscode-json-languageserver distribution. Remote schema retrieval is controlled by server settings.",
    },
    Entry {
        id: "html-language-server",
        name: "HTML · HTML Language Server",
        languages: &["html"],
        extensions: &["html", "htm"],
        roots: &["package.json", ".git"],
        platforms: DESKTOP_PLATFORMS,
        architectures: DESKTOP_ARCHITECTURES,
        update_source: "https://registry.npmjs.org/vscode-langservers-extracted/latest",
        source: "https://github.com/hrsh7th/vscode-langservers-extracted",
        method: Method::Npm("vscode-langservers-extracted"),
        executable: "vscode-html-language-server",
        version_executable: "vscode-html-language-server",
        args: &["--stdio"],
        recommended: true,
        complementary: false,
        runtime: "Managed Node LTS",
        notes: "Shared VS Code server package for HTML, CSS and ESLint.",
    },
    Entry {
        id: "css-language-server",
        name: "CSS / SCSS / Less · CSS Language Server",
        languages: &["css", "scss", "less"],
        extensions: &["css", "scss", "less"],
        roots: &["package.json", ".git"],
        platforms: DESKTOP_PLATFORMS,
        architectures: DESKTOP_ARCHITECTURES,
        update_source: "https://registry.npmjs.org/vscode-langservers-extracted/latest",
        source: "https://github.com/hrsh7th/vscode-langservers-extracted",
        method: Method::Npm("vscode-langservers-extracted"),
        executable: "vscode-css-language-server",
        version_executable: "vscode-css-language-server",
        args: &["--stdio"],
        recommended: true,
        complementary: false,
        runtime: "Managed Node LTS",
        notes: "Shared VS Code server package for HTML, CSS and ESLint.",
    },
    Entry {
        id: "eslint",
        name: "JavaScript / TypeScript · ESLint",
        languages: TS,
        extensions: &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"],
        roots: ESLINT_CONFIGS,
        platforms: DESKTOP_PLATFORMS,
        architectures: DESKTOP_ARCHITECTURES,
        update_source: "https://registry.npmjs.org/vscode-langservers-extracted/latest",
        source: "https://github.com/hrsh7th/vscode-langservers-extracted",
        method: Method::Npm("vscode-langservers-extracted"),
        executable: "vscode-eslint-language-server",
        version_executable: "vscode-eslint-language-server",
        args: &["--stdio"],
        recommended: true,
        complementary: true,
        runtime: "Managed Node LTS",
        notes: "Requires an ESLint config and a project-local ESLint dependency. Shares the VS Code server package with HTML and CSS.",
    },
    Entry {
        id: "tailwindcss",
        name: "Tailwind CSS · IntelliSense",
        languages: &[
            "html",
            "css",
            "scss",
            "less",
            "typescript",
            "javascript",
            "typescriptreact",
            "javascriptreact",
        ],
        extensions: &[
            "html", "htm", "css", "scss", "less", "ts", "tsx", "mts", "cts", "js", "jsx", "mjs",
            "cjs",
        ],
        roots: TAILWIND_CONFIGS,
        platforms: DESKTOP_PLATFORMS,
        architectures: DESKTOP_ARCHITECTURES,
        update_source: "https://registry.npmjs.org/@tailwindcss%2flanguage-server/latest",
        source: "https://github.com/tailwindlabs/tailwindcss-intellisense",
        method: Method::Npm("@tailwindcss/language-server"),
        executable: "tailwindcss-language-server",
        version_executable: "tailwindcss-language-server",
        args: &["--stdio"],
        recommended: true,
        complementary: true,
        runtime: "Managed Node LTS",
        notes: "Requires a Tailwind config or a Tailwind dependency declared in package.json.",
    },
    Entry {
        id: "yaml-language-server",
        name: "YAML · YAML Language Server",
        languages: &["yaml"],
        extensions: &["yaml", "yml"],
        roots: &[".git"],
        platforms: DESKTOP_PLATFORMS,
        architectures: DESKTOP_ARCHITECTURES,
        update_source: "https://registry.npmjs.org/yaml-language-server/latest",
        source: "https://github.com/redhat-developer/yaml-language-server",
        method: Method::Npm("yaml-language-server"),
        executable: "yaml-language-server",
        version_executable: "yaml-language-server",
        args: &["--stdio"],
        recommended: true,
        complementary: false,
        runtime: "Managed Node LTS",
        notes: "Supports local schemas through yaml.schemas or a YAML language-server modeline.",
    },
    Entry {
        id: "tombi",
        name: "TOML · Tombi",
        languages: &["toml"],
        extensions: &["toml"],
        roots: &["tombi.toml", "pyproject.toml", ".git"],
        platforms: DESKTOP_PLATFORMS,
        architectures: DESKTOP_ARCHITECTURES,
        update_source: "https://api.github.com/repos/tombi-toml/tombi/releases/latest",
        source: "https://github.com/tombi-toml/tombi",
        method: Method::GithubTombi,
        executable: "tombi",
        version_executable: "tombi",
        args: &["lsp"],
        recommended: true,
        complementary: false,
        runtime: "Native executable",
        notes: "Official ZIP or tar.gz release verified against the published asset SHA-256.",
    },
    Entry {
        id: "lua-language-server",
        name: "Lua · Lua Language Server",
        languages: &["lua"],
        extensions: &["lua"],
        roots: &[".luarc.json", ".luarc.jsonc", ".git"],
        platforms: DESKTOP_PLATFORMS,
        architectures: DESKTOP_ARCHITECTURES,
        update_source: "https://api.github.com/repos/LuaLS/lua-language-server/releases/latest",
        source: "https://github.com/LuaLS/lua-language-server",
        method: Method::GithubLua,
        executable: "lua-language-server",
        version_executable: "lua-language-server",
        args: &[],
        recommended: true,
        complementary: false,
        runtime: "Native executable and bundled LuaLS resources",
        notes: "Official ZIP or tar.gz release verified against the published asset SHA-256. Windows x64, macOS/Linux x64 and arm64.",
    },
    Entry {
        id: "gopls",
        name: "Go · gopls",
        languages: &["go"],
        extensions: &["go"],
        roots: &["go.work", "go.mod", ".git"],
        platforms: DESKTOP_PLATFORMS,
        architectures: DESKTOP_ARCHITECTURES,
        update_source: "https://proxy.golang.org/golang.org/x/tools/gopls/@latest",
        source: "https://github.com/golang/tools/tree/master/gopls",
        method: Method::GoModule,
        executable: "gopls",
        version_executable: "gopls",
        args: &["serve"],
        recommended: true,
        complementary: false,
        runtime: "Go on PATH, recent enough to build the selected gopls and load the project",
        notes: "Official Go module built in isolation with Go module checksum verification. Install or update Go separately.",
    },
];

pub fn entry(id: &str) -> Option<&'static Entry> {
    CATALOG.iter().find(|e| e.id == id)
}

pub fn root(path: &Path, entry: &Entry) -> PathBuf {
    let start = path.parent().unwrap_or(path);
    start
        .ancestors()
        .find(|p| entry.roots.iter().any(|m| p.join(m).exists()))
        .unwrap_or(start)
        .to_path_buf()
}

pub fn primary(language: &str) -> Option<&'static Entry> {
    CATALOG
        .iter()
        .find(|e| e.recommended && !e.complementary && e.languages.contains(&language))
}

impl Entry {
    /// Installation and rollback are shared for the executables in this package.
    pub fn package_owner(&self) -> &'static str {
        match self.method {
            Method::Npm("vscode-langservers-extracted") => "html-language-server",
            _ => self.id,
        }
    }

    pub(crate) fn project_matches(&self, root: &Path) -> bool {
        if !self.project_scoped() {
            return true;
        }
        if self.roots.iter().any(|marker| root.join(marker).is_file()) {
            return true;
        }
        let manifest = root.join("package.json");
        // Project discovery only needs small manifests and never executes configuration.
        let Some(package) = std::fs::File::open(manifest)
            .ok()
            .filter(|file| file.metadata().is_ok_and(|meta| meta.len() <= 1024 * 1024))
            .and_then(|file| serde_json::from_reader::<_, serde_json::Value>(file).ok())
        else {
            return false;
        };
        match self.id {
            "eslint" => package["eslintConfig"].is_object(),
            "tailwindcss" => ["dependencies", "devDependencies", "peerDependencies"]
                .iter()
                .any(|section| package[section]["tailwindcss"].is_string()),
            _ => false,
        }
    }

    pub(crate) fn project_scoped(&self) -> bool {
        matches!(self.id, "eslint" | "tailwindcss")
    }

    pub(crate) fn settings(
        &self,
        root: &Path,
        overrides: Option<&serde_json::Value>,
    ) -> serde_json::Value {
        let mut settings = match self.id {
            // The extracted server requests the empty configuration section.
            "eslint" => serde_json::json!({
                "validate": "on",
                "run": "onType",
                "format": false,
                "experimental": {},
                "nodePath": null,
                "options": {},
                "useESLintClass": true,
                "rulesCustomizations": [],
                "codeActionOnSave": {"mode": "all"},
                "problems": {"shortenToSingleLine": false},
                "codeAction": {
                    "disableRuleComment": {"enable": false},
                    "showDocumentation": {"enable": false}
                },
                "workspaceFolder": {
                    "uri": crate::lsp::uri(root).unwrap_or_default(),
                    "name": root.file_name().unwrap_or_default().to_string_lossy()
                },
                "workingDirectory": {"mode": "location"}
            }),
            _ => serde_json::json!({}),
        };
        if let Some(overrides) = overrides.and_then(serde_json::Value::as_object) {
            settings.as_object_mut().unwrap().extend(overrides.clone());
        }
        settings
    }

    pub fn download_page(&self) -> String {
        match self.method {
            Method::GithubRust | Method::GithubClang | Method::GithubLua | Method::GithubTombi => {
                format!("{}/releases", self.source)
            }
            Method::Npm(package) => format!("https://www.npmjs.com/package/{package}"),
            Method::GoModule => "https://pkg.go.dev/golang.org/x/tools/gopls".into(),
            Method::Python(package) => format!("https://pypi.org/project/{package}/#files"),
        }
    }

    pub fn supports_host(&self) -> bool {
        self.supports(std::env::consts::OS, std::env::consts::ARCH)
    }

    pub fn supports(&self, os: &str, architecture: &str) -> bool {
        self.platforms.contains(&os)
            && self.architectures.contains(&architecture)
            && !(self.method == Method::GithubLua && os == "windows" && architecture == "aarch64")
    }

    pub fn initialization_options(&self) -> serde_json::Value {
        if self.id == "ruff" {
            serde_json::json!({"settings":{}})
        } else {
            serde_json::Value::Null
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_ids_defaults_and_language_associations_are_consistent() {
        let mut ids = std::collections::BTreeSet::new();
        let mut defaults = std::collections::BTreeSet::new();

        for entry in CATALOG {
            assert!(ids.insert(entry.id));
            assert!(!entry.executable.is_empty());
            assert!(!entry.extensions.is_empty());
            let source = url::Url::parse(entry.source).unwrap();
            assert_eq!(source.scheme(), "https");
            assert!(source.username().is_empty());
            assert!(!entry.supports("unknown", "x86_64"));
            assert!(!entry.supports("windows", "unknown"));

            if entry.recommended && !entry.complementary {
                for language in entry.languages {
                    assert!(defaults.insert(language), "duplicate primary: {language}");
                }
            }

            for extension in entry.extensions {
                assert!(
                    crate::lsp::language(Path::new(&format!("file.{extension}")))
                        .is_some_and(|language| entry.languages.contains(&language)),
                    "{extension}"
                );
            }
        }

        assert_eq!(
            primary("typescript").unwrap().id,
            "typescript-language-server"
        );
        assert_eq!(primary("python").unwrap().id, "pyright");
        assert!(!entry("clangd").unwrap().supports("windows", "aarch64"));
    }

    #[test]
    #[ignore = "opt-in release catalog filtering and snippet parsing timings"]
    fn language_intelligence_operation_timings() {
        use std::{hint::black_box, time::Instant};
        let start = Instant::now();

        for _ in 0..10000 {
            let matches: Vec<_> = CATALOG
                .iter()
                .filter(|e| {
                    format!("{} {}", e.name, e.languages.join(" "))
                        .to_lowercase()
                        .contains(black_box("type"))
                })
                .collect();
            black_box(matches);
        }

        println!(
            "Catalog: {} entries, 10000 filters, {} us total",
            CATALOG.len(),
            start.elapsed().as_micros()
        );
        let source = "fn ${1:name}(${2:arg}) {\n    $1($2);\n    $0\n}";
        let start = Instant::now();
        for _ in 0..10000 {
            black_box(crate::snippet::expand(black_box(source)).unwrap());
        }
        println!(
            "Snippet: {} bytes, 10000 parses, {} us total",
            source.len(),
            start.elapsed().as_micros()
        );
    }
}
