//! Writes every built-in template as .docx, .txt and .json into a folder, plus templates.json
//! (all of them, for the builder preview). Run: `cargo run --example export_templates -- out/`
use respondr_voice_text::campaigns::{export, library};

fn main() -> std::io::Result<()> {
    let dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "templates".into());
    std::fs::create_dir_all(&dir)?;
    let all = library::builtins();
    for t in &all {
        std::fs::write(format!("{dir}/{}.docx", t.id), export::to_docx(t))?;
        std::fs::write(format!("{dir}/{}.txt", t.id), export::to_text(t))?;
        std::fs::write(format!("{dir}/{}.json", t.id), export::to_json(t))?;
    }
    std::fs::write(
        format!("{dir}/templates.json"),
        serde_json::to_string_pretty(&all).unwrap(),
    )?;
    println!("wrote {} templates to {dir}", all.len());
    Ok(())
}
