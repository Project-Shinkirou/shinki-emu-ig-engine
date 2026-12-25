use shinki_emu_build::{CoreBuildManifest, write_core_build_manifest};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=.shinki/runtime.json");
    println!("cargo:rerun-if-env-changed=SHINKI_EMU_PRODUCT_VERSION");
    if std::env::var("CARGO_CFG_TARGET_OS")? == "ios" {
        println!(
            "cargo:rustc-cdylib-link-arg=-Wl,-install_name,@rpath/shinki.emu.ig-engine.framework/shinki.emu.ig-engine"
        );
    }
    let mut manifest = CoreBuildManifest::new("shinki.emu.ig-engine", "rust-cdylib")?;
    println!("cargo:rerun-if-env-changed=IG_COREKIT_FONTS");
    println!("cargo:rustc-check-cfg=cfg(ig_bundled_fonts)");
    if let Some(fonts) = std::env::var_os("IG_COREKIT_FONTS") {
        let fonts = std::path::PathBuf::from(fonts).canonicalize()?;
        for locale in ["JP", "SC"] {
            let name = format!("NotoSans{locale}-Variable.ttf");
            let source = fonts.join(&name);
            println!("cargo:rerun-if-changed={}", source.display());
            std::fs::copy(
                source,
                std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join(name),
            )?;
        }
        println!("cargo:rustc-cfg=ig_bundled_fonts");
        manifest.licenses.push(shinki_emu_build::BuildAsset {
            source: std::path::Path::new(".shinki/OFL-NotoSans.txt").canonicalize()?,
            dest: "licenses/OFL-NotoSans.txt".into(),
        });
    }
    write_core_build_manifest(&manifest)?;
    Ok(())
}
