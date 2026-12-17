use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // #4 fallback path: the shell's own panel source, so the compositor draws exactly what the
    // shell would; and the title bars of decorated windows (COMP-003). Tokens come from
    // stormdesk-theme (THEME-003).
    let out = PathBuf::from(std::env::var("OUT_DIR")?);
    let gen_dir = out.join("theme");
    stormdesk_theme::write_slint_theme(&gen_dir)?;

    let config = slint_build::CompilerConfiguration::new().with_include_paths(vec![gen_dir]);
    slint_build::compile_with_config("ui/compositor.slint", config)?;
    Ok(())
}
