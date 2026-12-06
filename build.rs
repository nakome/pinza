// Genera el icono (dibujado en código) y lo incrusta en el .exe junto con el manifiesto y la versión.
#[path = "src/art.rs"]
mod art;
use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=src/art.rs");
    println!("cargo:rerun-if-changed=assets/pinza.manifest");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    // .ico con entradas PNG
    let sizes = [16u32, 20, 24, 32, 40, 48, 64, 128, 256];
    let pngs: Vec<Vec<u8>> = sizes.iter().map(|&s| art::app_icon(s).encode_png().unwrap()).collect();
    let mut ico = vec![0u8, 0, 1, 0];
    ico.extend((sizes.len() as u16).to_le_bytes());
    let mut off = 6 + 16 * sizes.len() as u32;
    for (i, &s) in sizes.iter().enumerate() {
        let b = if s >= 256 { 0u8 } else { s as u8 };
        ico.extend([b, b, 0, 0]);
        ico.extend(1u16.to_le_bytes());
        ico.extend(32u16.to_le_bytes());
        ico.extend((pngs[i].len() as u32).to_le_bytes());
        ico.extend(off.to_le_bytes());
        off += pngs[i].len() as u32;
    }
    for p in &pngs {
        ico.extend(p);
    }
    let ico_path = out.join("pinza.ico");
    fs::write(&ico_path, &ico).unwrap();
    fs::write(out.join("pinza_256.png"), &pngs[sizes.len() - 1]).unwrap();

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("assets/pinza.manifest");
    let fwd = |p: &PathBuf| p.to_string_lossy().replace('\\', "/");
    let ver = env::var("CARGO_PKG_VERSION").unwrap();
    let v: Vec<&str> = ver.split('.').collect();
    let rc = format!(
        r#"1 ICON "{ico}"
1 24 "{man}"
1 VERSIONINFO
FILEVERSION {a},{b},{c},0
PRODUCTVERSION {a},{b},{c},0
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "0C0A04B0"
    BEGIN
      VALUE "CompanyName", "Clínica Asubío"
      VALUE "FileDescription", "Pinza: cuerda de capturas y portapapeles"
      VALUE "FileVersion", "{ver}"
      VALUE "InternalName", "Pinza"
      VALUE "OriginalFilename", "Pinza.exe"
      VALUE "ProductName", "Pinza"
      VALUE "ProductVersion", "{ver}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0C0A, 1200
  END
END
"#,
        ico = fwd(&ico_path),
        man = fwd(&manifest),
        a = v[0],
        b = v[1],
        c = v[2],
        ver = ver
    );
    let rc_path = out.join("pinza.rc");
    // UTF-8 con BOM para que zig rc lea bien las tildes
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend(rc.as_bytes());
    fs::write(&rc_path, bytes).unwrap();
    let obj = out.join("pinza_res.obj");
    let st = Command::new("zig")
        .args(["rc", "/:output-format", "coff", "/:target", "x64", "/:auto-includes", "none", "/fo"])
        .arg(&obj)
        .arg("--")
        .arg(&rc_path)
        .status()
        .expect("zig rc");
    assert!(st.success(), "zig rc falló");
    println!("cargo:rustc-link-arg-bins={}", obj.display());
}
