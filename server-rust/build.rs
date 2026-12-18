use std::{
    env, fs,
    path::{Path, PathBuf},
};

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => panic!("read {}: {error}", dir.display()),
    };
    for entry in entries {
        let entry = entry.expect("resource dir entry");
        let path = entry.path();
        if entry.file_type().expect("resource file type").is_dir() {
            collect_files(root, &path, out);
        } else {
            let relative = path
                .strip_prefix(root)
                .expect("resource relative path")
                .to_string_lossy()
                .replace('\\', "/");
            out.push((relative, path));
        }
    }
}

fn write_table(out: &mut String, name: &str, prefix: &str, manifest_dir: &Path) {
    let root = manifest_dir.join("resources").join(prefix);
    let mut files = Vec::new();
    collect_files(&root, &root, &mut files);
    files.sort_by(|left, right| left.0.cmp(&right.0));
    out.push_str(&format!("pub static {name}: &[(&str, &[u8])] = &[\n"));
    for (relative, path) in files {
        let absolute = path
            .to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        out.push_str(&format!(
            "    ({relative:?}, include_bytes!({absolute:?})),\n"
        ));
    }
    out.push_str("];\n");
}

fn main() {
    println!("cargo:rerun-if-env-changed=DANMO_APP_VERSION");
    if let Ok(version) = env::var("DANMO_APP_VERSION") {
        let version = version.trim().trim_start_matches('v');
        if !version.is_empty() {
            println!("cargo:rustc-env=DANMO_APP_VERSION={version}");
        }
    }
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    println!("cargo:rerun-if-changed=resources");
    let mut generated = String::new();
    write_table(&mut generated, "HOME_FILES", "home", &manifest_dir);
    write_table(&mut generated, "PLUGIN_FILES", "plugins", &manifest_dir);
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("out dir"));
    fs::write(out_dir.join("builtin_resources.rs"), generated).expect("write generated resources");
}
