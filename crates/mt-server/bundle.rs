// 只嵌入发布所需的文件，忽略 Vite 清单、source map 和临时文件。
use std::{env, fs, path::Path};

pub fn generate() {
    let root = Path::new("../../web/dist");
    println!("cargo:rerun-if-changed={}", root.display());
    let mut files = [
        "index.html",
        "offline.html",
        "sw.js",
        "manifest.webmanifest",
        "icon.svg",
        "icon-192.png",
        "icon-512.png",
        "report/report.js",
        "report/report.css",
        "licenses/LICENSE.txt",
        "licenses/NOTICE.txt",
        "licenses/THIRD_PARTY_NOTICES.txt",
    ]
    .map(String::from)
    .to_vec();
    let assets =
        fs::read_dir(root.join("assets")).expect("请先运行 pnpm --dir web build 生成 web/dist");
    for entry in assets {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        if !name.starts_with('.') && (name.ends_with(".js") || name.ends_with(".css")) {
            files.push(format!("assets/{name}"));
        }
    }
    assert!(
        files
            .iter()
            .any(|s| s.starts_with("assets/") && s.ends_with(".js"))
    );
    files.sort();
    let mut code = String::from("match path {\n");
    let root = root.canonicalize().unwrap();
    for file in files {
        let path = root.join(&file);
        assert!(
            path.is_file() && path.canonicalize().unwrap().starts_with(&root),
            "invalid asset {file}"
        );
        let mime = match file.rsplit('.').next().unwrap() {
            "html" => "text/html; charset=utf-8",
            "css" => "text/css; charset=utf-8",
            "js" => "text/javascript; charset=utf-8",
            "svg" => "image/svg+xml",
            "png" => "image/png",
            "webmanifest" => "application/manifest+json",
            "txt" => "text/plain; charset=utf-8",
            _ => unreachable!(),
        };
        code.push_str(&format!(
            "{:?} => Some(({mime:?}, include_bytes!({path:?}))),\n",
            format!("/{file}")
        ));
    }
    code.push_str("_ => None }");
    fs::write(
        Path::new(&env::var_os("OUT_DIR").unwrap()).join("web.rs"),
        code,
    )
    .unwrap();
}
