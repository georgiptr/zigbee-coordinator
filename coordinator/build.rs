#[path = "src/icon.rs"]
mod icon;

use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=src/icon.rs");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-env-changed=RC");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    assert_eq!(
        env::var("CARGO_CFG_TARGET_ENV").as_deref(),
        Ok("msvc"),
        "use the Windows MSVC toolchain"
    );
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    fs::write(out.join("coordinator.ico"), executable_icon()).expect("write executable icon");
    fs::copy("app.manifest", out.join("app.manifest")).expect("copy manifest");
    fs::write(
        out.join("app.rc"),
        format!(
            "1 ICON \"coordinator.ico\"\n1 24 \"app.manifest\"\n{}",
            version_info()
        ),
    )
    .expect("write resources");
    let compiler = env::var_os("RC")
        .map(PathBuf::from)
        .or_else(find_rc)
        .unwrap_or_else(|| "rc.exe".into());
    let result = Command::new(compiler)
        .current_dir(&out)
        .args(["/nologo", "/fo", "app.res", "app.rc"])
        .status()
        .expect("run Windows SDK rc.exe (or set RC to its absolute path)");
    assert!(result.success(), "Windows resource compilation failed");
    println!(
        "cargo:rustc-link-arg-bin=zigbee-coordinator={}",
        out.join("app.res").display()
    );
    println!("cargo:rustc-link-arg-bin=zigbee-coordinator=/MANIFEST:NO");
}

fn find_rc() -> Option<PathBuf> {
    let base = PathBuf::from(env::var_os("ProgramFiles(x86)")?).join("Windows Kits/10/bin");
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else if cfg!(target_arch = "x86") {
        "x86"
    } else {
        "x64"
    };
    fs::read_dir(base)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name();
            let version = name
                .to_str()?
                .split('.')
                .map(str::parse::<u32>)
                .collect::<Result<Vec<_>, _>>()
                .ok()?;
            let compiler = entry.path().join(arch).join("rc.exe");
            compiler.is_file().then_some((version, compiler))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, path)| path)
}

fn executable_icon() -> Vec<u8> {
    let sizes = [16u8, 32, 48];
    let mut ico = vec![0, 0, 1, 0, sizes.len() as u8, 0];
    let mut images = Vec::new();
    for size in sizes {
        let edge = usize::from(size);
        let pixels = icon::pixels(edge, [0, 120, 71], false);
        let mask_stride = edge.div_ceil(32) * 4;
        let bitmap_size = 40 + pixels.len() + edge * mask_stride;
        let offset = 6 + sizes.len() * 16 + images.len();
        ico.extend_from_slice(&[size, size, 0, 0, 1, 0, 32, 0]);
        ico.extend_from_slice(&(bitmap_size as u32).to_le_bytes());
        ico.extend_from_slice(&(offset as u32).to_le_bytes());
        images.extend_from_slice(&40u32.to_le_bytes());
        images.extend_from_slice(&(edge as u32).to_le_bytes());
        images.extend_from_slice(&((edge * 2) as u32).to_le_bytes());
        images.extend_from_slice(&[1, 0, 32, 0]);
        images.extend_from_slice(&[0; 24]);
        for row in pixels.chunks_exact(edge * 4).rev() {
            images.extend_from_slice(row);
        }
        for row in pixels.chunks_exact(edge * 4).rev() {
            let mut mask = vec![0; mask_stride];
            for (x, pixel) in row.as_chunks::<4>().0.iter().enumerate() {
                if pixel[3] == 0 {
                    mask[x / 8] |= 0x80 >> (x % 8);
                }
            }
            images.extend_from_slice(&mask);
        }
    }
    ico.extend(images);
    ico
}

/// Version resource; Task Manager's Startup apps shows `FileDescription` as the app name.
fn version_info() -> String {
    let version = env::var("CARGO_PKG_VERSION").expect("Cargo sets the version");
    let numbers = ["MAJOR", "MINOR", "PATCH"]
        .map(|part| env::var(format!("CARGO_PKG_VERSION_{part}")).expect("Cargo sets the version"))
        .join(",");
    format!(
        r#"1 VERSIONINFO
FILEVERSION {numbers},0
PRODUCTVERSION {numbers},0
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "FileDescription", "Zigbee Coordinator"
      VALUE "ProductName", "Zigbee Coordinator"
      VALUE "FileVersion", "{version}"
      VALUE "ProductVersion", "{version}"
      VALUE "OriginalFilename", "zigbee-coordinator.exe"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    )
}
