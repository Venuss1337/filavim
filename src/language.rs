//! Shared file associations for native editing and language services.
use std::path::Path;

pub fn language_id(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()? {
        "rs" => Some("rust"),
        "py" | "pyi" | "pyw" => Some("python"),
        "ts" | "mts" | "cts" => Some("typescript"),
        "tsx" => Some("typescriptreact"),
        "js" | "mjs" | "cjs" => Some("javascript"),
        "jsx" => Some("javascriptreact"),
        "c" | "h" => Some("c"),
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => Some("cpp"),
        "go" => Some("go"),
        "html" | "htm" => Some("html"),
        "css" => Some("css"),
        "scss" => Some("scss"),
        "less" => Some("less"),
        "yaml" | "yml" => Some("yaml"),
        "toml" => Some("toml"),
        "lua" => Some("lua"),
        "json" => Some("json"),
        "jsonc" => Some("jsonc"),
        _ => None,
    }
}
