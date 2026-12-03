use anyhow::{bail, Result};
use std::io::{self, BufRead, Write};

pub fn is_tty() -> bool {
    unsafe { libc::isatty(0) == 1 && libc::isatty(1) == 1 }
}

/// Every destructive command calls this first, so scripts and pipes can't run them by accident. It is not a
/// security boundary against a program that drives a terminal; the per-proposal confirmation words and the
/// rule that hullspace only applies changes when asked are what stand in for that.
pub fn require_tty() -> Result<()> {
    if !is_tty() {
        bail!(
            "this action changes your disk and needs an interactive terminal so you can review \
             and consent to each item; refusing to run non-interactively (nothing was changed)"
        );
    }
    Ok(())
}

pub fn ask(msg: &str) -> Result<String> {
    print!("{msg}");
    io::stdout().flush()?;
    let mut line = String::new();
    if io::stdin().lock().read_line(&mut line)? == 0 {
        bail!("input closed; aborting without making changes");
    }
    Ok(line.trim().to_string())
}

/// Final gate before anything is moved or deleted: the user must type an exact word.
pub fn confirm_typed(word: &str, msg: &str) -> Result<bool> {
    println!("{msg}");
    let answer = ask(&format!("Type '{word}' to proceed (anything else cancels): "))?;
    Ok(answer == word)
}


use hullspace_core::consent::{ConsentGate, Proposal};
use hullspace_core::quarantine::ActionReport;
use hullspace_core::util::{display_path, human};

/// Show a core proposal verbatim, ask for its confirmation word, and execute it.
pub fn confirm_and_run(gate: &ConsentGate, p: Proposal) -> Result<Option<ActionReport>> {
    println!("\n{}", p.title);
    for l in p.lines.iter().take(40) {
        println!("  {l}");
    }
    if p.lines.len() > 40 {
        println!("  ... and {} more", p.lines.len() - 40);
    }
    for w in &p.warnings {
        println!("  ⚠ {w}");
    }
    if !confirm_typed(&p.confirm_word, &p.note)? {
        gate.cancel(&p.token);
        println!("Cancelled; nothing changed.");
        return Ok(None);
    }
    let report = gate.execute(&p.token, &p.confirm_word)?;
    for (path, bytes) in &report.done {
        println!("  ✓ {} ({})", display_path(path), human(*bytes));
    }
    for (path, why) in &report.skipped {
        println!("  skipped {}: {why}", display_path(path));
    }
    for line in &report.output {
        println!("  {line}");
    }
    if let Some(b) = &report.batch_id {
        if !p.permanent && !report.done.is_empty() {
            println!("\nBatch {b}. Undo: `hullspace restore {b}`. Free the space: `hullspace purge`.");
        }
    }
    Ok(Some(report))
}
