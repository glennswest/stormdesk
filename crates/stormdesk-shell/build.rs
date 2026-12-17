use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // THEME-003: tokens are generated from stormdesk-theme, never hand-written in .slint files.
    let out = PathBuf::from(std::env::var("OUT_DIR")?);
    let gen_dir = out.join("theme");
    stormdesk_theme::write_slint_theme(&gen_dir)?;

    let config = slint_build::CompilerConfiguration::new().with_include_paths(vec![gen_dir]);
    slint_build::compile_with_config("ui/shell.slint", config)?;
    Ok(())
}
