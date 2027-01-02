//! Puts the web page into the program, if `web.sh` has made it: each file of `web/` as a constant.
use std::path::{Path, PathBuf};
use std::{env, fs};

fn main() {
    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("../web");
    println!("cargo::rerun-if-changed={}", web.display());
    let mut files = vec![];
    if env::var("CARGO_CFG_TARGET_ARCH").unwrap() != "wasm32" {
        list(&web, &mut files);
    }
    let mut code = String::from("&[\n");
    for file in files {
        let name = file.strip_prefix(&web).unwrap().with_extension("").to_string_lossy().replace('\\', "/");
        let kind = match name.rsplit('.').next().unwrap() {
            "html" => "text/html; charset=utf-8",
            "js" => "text/javascript",
            "wasm" => "application/wasm",
            "ttf" => "font/ttf",
            _ => "application/octet-stream",
        };
        code += &format!("({name:?}, {kind:?}, include_bytes!({:?})),\n", file.canonicalize().unwrap());
    }
    fs::write(Path::new(&env::var("OUT_DIR").unwrap()).join("page.rs"), code + "]").unwrap();
}

fn list(folder: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            list(&path, files);
        } else if path.extension().is_some_and(|e| e == "gz") {
            files.push(path);
        }
    }
}
