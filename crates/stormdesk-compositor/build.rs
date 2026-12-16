use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // #4 fallback path: compile the shell's own panel source, with tokens from stormdesk-theme
    // (THEME-003), so the compositor draws exactly what the shell would.
    let out = PathBuf::from(std::env::var("OUT_DIR")?);
    let gen_dir = out.join("theme");
    std::fs::create_dir_all(&gen_dir)?;
    std::fs::write(
        gen_dir.join("tokens.slint"),
        stormdesk_theme::slint_tokens(),
    )?;

    let config = slint_build::CompilerConfiguration::new().with_include_paths(vec![gen_dir]);
    slint_build::compile_with_config("../stormdesk-shell/ui/shell.slint", config)?;
    Ok(())
}
