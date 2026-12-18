//! Assemble Studio at compile time. The HTTP server still serves one offline page.
use base64::{engine::general_purpose::STANDARD, Engine};
use std::path::{Component, Path, PathBuf};
use std::{env, fs};

fn main() {
    println!("cargo:rerun-if-changed=studio");
    let template = read_asset("index.html");
    let mut page = String::new();
    for line in template.lines() {
        let Some(directive) = line.trim_start().strip_prefix("<!-- include ") else {
            page.push_str(line);
            page.push('\n');
            continue;
        };
        let name = directive
            .strip_suffix(" -->")
            .unwrap_or_else(|| panic!("Invalid Studio include: {line}"));
        let indent = &line[..line.len() - line.trim_start().len()];
        for part in read_asset(name).lines() {
            if !part.is_empty() {
                page.push_str(indent);
            }
            page.push_str(part);
            page.push('\n');
        }
    }

    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("studio.html"), page).expect("Cannot write the Studio page");
}

fn read_asset(name: &str) -> String {
    assert!(
        Path::new(name)
            .components()
            .all(|c| matches!(c, Component::Normal(_))),
        "Invalid Studio asset path: {name}"
    );
    let mut text = fs::read_to_string(Path::new("studio").join(name))
        .unwrap_or_else(|e| panic!("Cannot read studio/{name}: {e}"));
    if name == "styles/fonts.css" {
        for font in ["geist-latin.woff2", "geist-mono-latin.woff2"] {
            let bytes = fs::read(Path::new("studio/fonts").join(font))
                .unwrap_or_else(|e| panic!("Cannot read Studio font {font}: {e}"));
            text = text.replace(
                &format!("url(../fonts/{font})"),
                &format!("url(data:font/woff2;base64,{})", STANDARD.encode(bytes)),
            );
        }
    }
    text
}
