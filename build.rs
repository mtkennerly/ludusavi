use std::hash::{DefaultHasher, Hasher};

fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-env-changed=LUDUSAVI_VERSION");
    println!("cargo:rerun-if-env-changed=LUDUSAVI_VARIANT");
    println!("cargo:rerun-if-changed=src/resource/manifest.rs");

    let manifest_source = std::fs::read("src/resource/manifest.rs")?;
    let mut hasher = DefaultHasher::new();
    hasher.write(&manifest_source);
    println!("cargo:rustc-env=LUDUSAVI_MANIFEST_SCHEMA_HASH={:016x}", hasher.finish());

    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=assets/windows/manifest.rc");
        println!("cargo:rerun-if-changed=assets/windows/manifest.xml");

        embed_resource::compile("assets/windows/manifest.rc", embed_resource::NONE)
            .manifest_required()
            .unwrap();
    }

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        println!("cargo:rustc-link-arg-bin=ludusavi=/EXPORT:RTSSHooksCompatibility,DATA");
    }

    Ok(())
}
