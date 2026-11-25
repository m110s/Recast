//! Kompajlira Blueprint (.blp) u GtkBuilder XML i pakuje sve u GResource.

use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let ui_out = out.join("ui");
    fs::create_dir_all(&ui_out).expect("ui out dir");

    println!("cargo:rerun-if-changed=data");
    println!("cargo:rerun-if-env-changed=BLUEPRINT_COMPILER");

    let blp_dir = PathBuf::from("data/ui");
    let mut blps: Vec<PathBuf> = fs::read_dir(&blp_dir)
        .expect("data/ui")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "blp"))
        .collect();
    blps.sort();

    let compiler = env::var("BLUEPRINT_COMPILER").unwrap_or_else(|_| "blueprint-compiler".into());
    let status = Command::new(&compiler)
        .arg("batch-compile")
        .arg(&ui_out)
        .arg(&blp_dir)
        .args(&blps)
        .status()
        .unwrap_or_else(|e| {
            panic!("Ne mogu da pokrenem {compiler}: {e} (instaliraj blueprint-compiler)")
        });
    assert!(status.success(), "blueprint-compiler nije uspeo");

    let mut files = String::new();
    for blp in &blps {
        let stem = blp.file_stem().unwrap().to_string_lossy();
        files.push_str(&format!("    <file>ui/{stem}.ui</file>\n"));
    }
    // Sve naše ikonice (data/icons/scalable/<kategorija>/*.svg); AdwApplication ih sama
    // dodaje u icon theme preko resource base path-a + /icons.
    let icons_root = PathBuf::from("data/icons/scalable");
    let mut icons: Vec<String> = Vec::new();
    for cat in fs::read_dir(&icons_root).expect("data/icons/scalable").flatten() {
        for icon in fs::read_dir(cat.path()).into_iter().flatten().flatten() {
            let p = icon.path();
            if p.extension().is_some_and(|e| e == "svg") {
                let rel = p.strip_prefix("data").expect("data prefix");
                icons.push(rel.to_string_lossy().into_owned());
            }
        }
    }
    icons.sort();
    for icon in &icons {
        files.push_str(&format!("    <file>{icon}</file>\n"));
    }

    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<gresources>\n  <gresource prefix=\"/rs/recast/Recast\">\n{files}    <file>style.css</file>\n  </gresource>\n</gresources>\n"
    );
    let xml_path = out.join("recast.gresource.xml");
    fs::write(&xml_path, xml).expect("gresource xml");

    glib_build_tools::compile_resources(
        &[out.clone(), PathBuf::from("data")],
        xml_path.to_str().expect("utf8 path"),
        "recast.gresource",
    );
}
